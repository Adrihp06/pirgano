//! `places-batch --sources`: the official site of each place and literal passages with its hours,
//! prices, booking and access.
//!
//! Places are identified in groups against open data, then read many at a time but never with two
//! requests to one site. A place without a confirmed identity gets no sources at all.

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use pirgano_core::{FetchStatus, FetchedPage, PirganoConfig};
use pirgano_fetch::fetcher::{SITE_STOPPED, site_key};
use pirgano_fetch::place_page::{self, Page, Passage, PlaceNames};
use pirgano_fetch::{CacheStore, FetchOptions, Fetcher};
use pirgano_providers::providers::wikidata::places::{Identified, PlaceIdentifier, PlaceInput};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::OnceCell;
use url::Url;

/// Places per identification query.
const GROUP: usize = 50;
/// Pages of the official site read after the first one.
const VISIT_PAGES: usize = 3;
/// Pages shared by several places, such as the visitor page of a heritage agency.
const SHARED_PAGES: usize = 300;

struct Job {
    id: Value,
    line: usize,
    place: PlaceInput,
}

struct Reader {
    fetcher: Fetcher,
    pages: Mutex<HashMap<String, Arc<OnceCell<Arc<FetchedPage>>>>>,
    year: i32,
}

fn parse(line: &str) -> Result<(Value, PlaceInput)> {
    let row: Value = serde_json::from_str(line)?;
    let id = row["id"].clone();
    anyhow::ensure!(id.is_string() || id.is_number(), "id is required");
    let place: PlaceInput = serde_json::from_value(row)?;
    anyhow::ensure!(!place.name.trim().is_empty(), "name is required");
    anyhow::ensure!(
        place.lat.is_some() == place.lon.is_some(),
        "both lat and lon are required"
    );
    anyhow::ensure!(
        place.lat.is_none_or(|v| (-90.0..=90.0).contains(&v))
            && place.lon.is_none_or(|v| (-180.0..=180.0).contains(&v)),
        "invalid coordinates"
    );
    anyhow::ensure!(
        place.lat.is_some() || place.wikidata.is_some() || place.osm.is_some(),
        "coordinates, wikidata or osm are required to tell the place from its namesakes"
    );
    Ok((id, place))
}

/// Ids already answered. A line cut short by an interruption is removed, and answers marked
/// `retry` do not count.
fn answered(path: &Path) -> Result<HashSet<String>> {
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    else {
        return Ok(HashSet::new());
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    if whole < bytes.len() {
        file.set_len(whole as u64)?;
        file.seek(SeekFrom::End(0))?;
    }
    let mut done = HashSet::new();
    for line in bytes[..whole]
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
    {
        let row: Value = serde_json::from_slice(line)
            .with_context(|| format!("{} is not an output of this command", path.display()))?;
        let id = row["id"].to_string();
        if row["retry"] == json!(true) {
            done.remove(&id);
        } else {
            done.insert(id);
        }
    }
    Ok(done)
}

pub async fn run(mut cfg: PirganoConfig, cache: CacheStore, output: Option<PathBuf>) -> Result<()> {
    let start = Instant::now();
    let limit = cfg.places_batch.concurrency.max(1);
    // Places waiting for a busy site must not hold up the others.
    let in_flight = limit * 4;
    cfg.fetch.robots_timeout_ms = cfg.places_batch.robots_timeout_ms;
    cfg.fetch.timeout_ms = cfg.fetch.timeout_ms.max(cfg.fetch.robots_timeout_ms);
    cfg.fetch.max_concurrency = in_flight;
    let identifier = PlaceIdentifier::new(cfg.places_batch.clone(), &cfg.general.user_agent)?;
    let reader = Arc::new(Reader {
        fetcher: Fetcher::new(Arc::new(cfg), cache)?.one_request_per_site(limit),
        pages: Mutex::default(),
        year: chrono::Datelike::year(&chrono::Utc::now()),
    });

    let mut done = match &output {
        Some(path) => answered(path)?,
        None => HashSet::new(),
    };
    let skipped = done.len();
    let mut out: Box<dyn Write> = match &output {
        Some(path) => Box::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .with_context(|| path.display().to_string())?,
        ),
        None => Box::new(std::io::stdout()),
    };
    let mut write = |row: &Value| -> Result<()> {
        let mut line = serde_json::to_vec(row)?;
        line.push(b'\n');
        // One write, so that an interruption leaves at most one incomplete line.
        out.write_all(&line)?;
        Ok(out.flush()?)
    };

    let mut jobs = Vec::new();
    for (index, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match parse(&line) {
            Ok((id, place)) => {
                if done.insert(id.to_string()) {
                    jobs.push(Job {
                        id,
                        line: index + 1,
                        place,
                    });
                }
            }
            Err(error) => {
                let row = serde_json::from_str::<Value>(&line).unwrap_or_default();
                write(&json!({
                    "id": row["id"], "line": index + 1, "status": "error",
                    "error": error.to_string(),
                }))?;
            }
        }
    }

    let total = jobs.len();
    let (send, mut identified) = tokio::sync::mpsc::channel(GROUP);
    let identify = tokio::spawn(async move {
        let mut jobs = jobs.into_iter().peekable();
        while jobs.peek().is_some() {
            let group: Vec<Job> = jobs.by_ref().take(GROUP).collect();
            let places: Vec<PlaceInput> = group.iter().map(|j| j.place.clone()).collect();
            let found = identifier.identify(&places).await;
            for pair in group.into_iter().zip(found) {
                if send.send(pair).await.is_err() {
                    return;
                }
            }
        }
    });
    let mut reading = FuturesUnordered::new();
    let mut open = true;
    while open || !reading.is_empty() {
        tokio::select! {
            next = identified.recv(), if open && reading.len() < in_flight => match next {
                Some((job, found)) => {
                    let reader = reader.clone();
                    let (id, line) = (job.id.clone(), job.line);
                    // Its own task: whatever breaks on one page stays with that place.
                    let task = tokio::spawn(async move { reader.answer(job, found).await });
                    reading.push(async move { (id, line, task.await) });
                }
                None => open = false,
            },
            Some((id, line, answer)) = reading.next() => {
                write(&answer.unwrap_or_else(|_| json!({
                    "id": id, "line": line, "status": "error", "error": "reading failed",
                })))?;
            }
        }
    }
    identify.await?;
    let seconds = start.elapsed().as_secs_f64();
    eprintln!("{total} places in {seconds:.1} s ({skipped} already answered)");
    Ok(())
}

/// Sites where anybody can write about the place, never its own.
fn is_public_platform(url: &Url) -> bool {
    const PLATFORMS: &[&str] = &[
        "wikipedia.org",
        "wikidata.org",
        "wikimedia.org",
        "wikivoyage.org",
        "facebook.com",
        "instagram.com",
        "twitter.com",
        "x.com",
        "youtube.com",
        "tiktok.com",
        "tripadvisor.com",
        "tripadvisor.es",
        "booking.com",
        "google.com",
        "goo.gl",
        "openstreetmap.org",
        "yelp.com",
        "foursquare.com",
        "getyourguide.com",
        "viator.com",
        "airbnb.com",
        "expedia.com",
        "blogspot.com",
        "wordpress.com",
        "medium.com",
        "atlasobscura.com",
        "minube.com",
        "linktr.ee",
        "web.archive.org",
    ];
    let host = url.host_str().unwrap_or("");
    let under = |p: &&str| {
        host.strip_suffix(*p)
            .is_some_and(|h| h.is_empty() || h.ends_with('.'))
    };
    PLATFORMS.iter().any(|p| under(&p))
}

fn same_address(a: &Url, b: &Url) -> bool {
    let plain = |u: &Url| {
        let host = u
            .host_str()
            .unwrap_or("")
            .trim_start_matches("www.")
            .to_owned();
        (
            host,
            u.port(),
            u.path().trim_end_matches('/').to_owned(),
            u.query().map(str::to_owned),
        )
    };
    plain(a) == plain(b)
}

/// Why a page could not be used, in one word that callers can group by.
fn cause(page: &FetchedPage) -> Option<String> {
    let error = page.error.as_deref().unwrap_or("");
    let cause = match page.status {
        FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified => return None,
        _ if error.contains(SITE_STOPPED) || page.http_status == Some(429) => "rate_limited",
        _ if error.starts_with("could not verify robots.txt") => {
            if page.status == FetchStatus::Timeout {
                "robots_timeout"
            } else {
                "robots_unavailable"
            }
        }
        _ if error.starts_with("HTTP ") => return Some(error.replace("HTTP ", "http_")),
        FetchStatus::RobotsDisallowed => "robots_disallowed",
        FetchStatus::Blocked => "blocked",
        FetchStatus::JsRequired => "javascript",
        FetchStatus::Timeout => "timeout",
        FetchStatus::TooLarge => "too_large",
        FetchStatus::UnsupportedContentType => "unsupported_content",
        _ => "network",
    };
    Some(cause.to_owned())
}

/// The site exists and says no: another address must not take its place.
fn refuses(cause: &str) -> bool {
    matches!(cause, "rate_limited" | "robots_disallowed" | "blocked")
        || matches!(cause, "http_401" | "http_403" | "http_451")
}

fn temporary(cause: &str) -> bool {
    matches!(
        cause,
        "rate_limited" | "timeout" | "robots_timeout" | "robots_unavailable" | "network"
    ) || cause.starts_with("http_5")
}

impl Reader {
    async fn read(&self, url: &Url) -> Arc<FetchedPage> {
        let cell = {
            let mut pages = self.pages.lock().unwrap();
            if pages.len() >= SHARED_PAGES {
                pages.clear();
            }
            pages.entry(url.to_string()).or_default().clone()
        };
        let read = async {
            let options = FetchOptions {
                // Hours often sit in a footer or a side box that article extraction drops.
                selector: Some("body".into()),
                extract_links: true,
                extract_images: false,
                js_fallback: false,
                ..FetchOptions::default()
            };
            Arc::new(
                self.fetcher
                    .fetch_one_with_options(url.as_str(), &options)
                    .await,
            )
        };
        cell.get_or_init(|| read).await.clone()
    }

    async fn answer(&self, job: Job, mut found: Identified) -> Value {
        let start = Instant::now();
        let mut failures: Vec<Value> = Vec::new();
        let mut sources: Vec<Value> = Vec::new();
        let mut candidates: Vec<Value> = Vec::new();
        let mut retry = false;
        let mut status = if found.ambiguous { "ambiguous" } else { "none" };
        let place = PlaceNames::new(
            found.names.iter().map(String::as_str),
            found.towns.iter().map(String::as_str),
            job.place.r#type.as_deref(),
        );
        let mut addresses: Vec<(Url, &'static str)> = Vec::new();
        if let Some(own) = job.place.website.clone() {
            found.websites.push((own, "catalogue"));
        }
        for (raw, by) in &found.websites {
            let raw = raw.trim();
            let full = if raw.contains("://") {
                raw.to_owned()
            } else {
                format!("https://{raw}")
            };
            let Ok(url) = Url::parse(&full) else {
                failures.push(json!({"url": raw, "proposed_by": by, "cause": "invalid_url"}));
                continue;
            };
            if is_public_platform(&url) {
                failures
                    .push(json!({"url": raw, "proposed_by": by, "cause": "not_an_official_site"}));
            } else if !addresses.iter().any(|(known, _)| same_address(known, &url)) {
                addresses.push((url, by));
            }
        }
        if found.identity.is_none() {
            // Nothing ties these addresses to this place and not to a namesake.
            for (url, by) in addresses.drain(..) {
                candidates.push(json!({"url": url.as_str(), "proposed_by": by}));
            }
        }

        // Per site: a footer repeats on every page.
        let mut seen = BTreeSet::new();
        let mut bureau: Option<Value> = None;
        let mut queue = addresses.into_iter();
        while let Some((url, by)) = queue.next() {
            let page = self.read(&url).await;
            let judged = cause(&page).map_or_else(
                || {
                    let at = Url::parse(&page.final_url).unwrap_or_else(|_| url.clone());
                    let title = page.title.as_deref().unwrap_or("");
                    let read = Page {
                        url: &at,
                        title,
                        text: &page.content,
                    };
                    place_page::confirm(&read, &place, by != "catalogue")
                        .map(|accepted| (accepted, at.clone()))
                        .map_err(str::to_owned)
                },
                Err,
            );
            let (accepted, at) = match judged {
                Ok(accepted) => accepted,
                Err(cause) => {
                    retry |= temporary(&cause);
                    let stop = refuses(&cause);
                    failures.push(json!({"url": url.as_str(), "proposed_by": by, "cause": cause}));
                    if stop {
                        break;
                    }
                    continue;
                }
            };
            let role = if accepted.tourism {
                "tourism"
            } else {
                "official"
            };
            let passages = place_page::passages(
                &page.content,
                &place,
                accepted.named_only,
                self.year,
                &mut seen,
            );
            let mut main = source(role, &page, passages);
            main["proposed_by"] = json!(by);
            main["identity_proof"] = json!(accepted.proof);
            if accepted.tourism {
                // Keep looking for whoever runs the place.
                bureau.get_or_insert(main);
                continue;
            }
            status = "official";
            sources.push(main);
            let mut visits: Vec<(Url, bool)> = queue
                .by_ref()
                .filter(|(other, by)| *by != "catalogue" && site_key(other) == site_key(&at))
                .map(|(url, _)| (url, true))
                .collect();
            let links =
                place_page::visit_links(&page.links, &at, &place, accepted.dedicated, VISIT_PAGES);
            for (link, own) in links {
                if let Ok(link) = Url::parse(&link)
                    && !visits.iter().any(|(known, _)| same_address(known, &link))
                {
                    visits.push((link, own));
                }
            }
            visits.truncate(VISIT_PAGES);
            for (link, own) in visits {
                let page = self.read(&link).await;
                if let Some(cause) = cause(&page) {
                    retry |= temporary(&cause);
                    let stop = refuses(&cause);
                    failures.push(json!({"url": link.as_str(), "proposed_by": "official_site", "cause": cause}));
                    if stop {
                        break;
                    }
                    continue;
                }
                let repeated = sources.iter().any(|s| s["url"] == json!(page.final_url));
                let inside =
                    Url::parse(&page.final_url).is_ok_and(|u| site_key(&u) == site_key(&at));
                if repeated || !inside {
                    continue;
                }
                let passages =
                    place_page::passages(&page.content, &place, !own, self.year, &mut seen);
                if !passages.is_empty() {
                    let mut visit = source("visit", &page, passages);
                    visit["identity_proof"] = json!(format!("linked from {at}"));
                    sources.push(visit);
                }
            }
            break;
        }
        if sources.is_empty()
            && let Some(bureau) = bureau
        {
            status = "tourism";
            sources.push(bureau);
        }
        if let Some(text) = &found.description {
            if sources.is_empty() {
                status = "description";
            }
            sources.push(json!({
                "role": "description", "url": text.url, "title": text.title, "lang": text.lang,
                "text": text.text, "licence": "CC BY-SA 4.0", "retrieved_at": now(),
            }));
        }
        let mut row = json!({
            "id": job.id, "line": job.line, "status": status, "identity": found.identity,
            "sources": sources, "elapsed_ms": start.elapsed().as_millis() as u64,
        });
        for (key, value) in [
            ("alternatives", json!(found.alternatives)),
            ("candidates", json!(candidates)),
            ("failures", json!(failures)),
            ("unavailable", json!(found.unavailable)),
        ] {
            if value.as_array().is_some_and(|a| !a.is_empty()) {
                row[key] = value;
            }
        }
        if !found.hints.is_empty() {
            row["hints"] = json!({"osm": found.hints});
        }
        // Another read may help, unless the official site has already answered.
        let quoted = |s: &Value| s["passages"].as_array().is_some_and(|p| !p.is_empty());
        let settled = status == "official" && sources.iter().any(quoted);
        if !settled && (retry || !found.unavailable.is_empty()) {
            row["retry"] = json!(true);
        }
        row
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn source(role: &str, page: &FetchedPage, passages: Vec<Passage>) -> Value {
    let (other, own): (Vec<Passage>, Vec<Passage>) =
        passages.into_iter().partition(|p| p.about.is_some());
    let mut out = json!({
        "role": role, "url": page.final_url, "title": page.title, "retrieved_at": now(),
        "passages": own,
    });
    if !other.is_empty() {
        out["other_passages"] = json!(other);
    }
    out
}
