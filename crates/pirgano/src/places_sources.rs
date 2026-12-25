//! `places-batch --sources`: the site of each place and the pages of it that a visitor needs.
//!
//! Places are identified in groups against open data, then read many at a time but never with two
//! requests to one site. A place without a confirmed identity gets no pages, unless the address of
//! its catalogue names both the place and its town. Whoever reads the output judges what each page
//! says; this only answers for whose page it is.

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use pirgano_core::{FetchStatus, FetchedPage, PirganoConfig};
use pirgano_fetch::extract::{VisitLink, rank_visit_links};
use pirgano_fetch::fetcher::{SITE_STOPPED, site_key};
use pirgano_fetch::place_page::{self, Page, PlaceNames};
use pirgano_fetch::{CacheStore, FetchOptions, Fetcher};
use pirgano_providers::providers::wikidata::places::{Identified, PlaceIdentifier, PlaceInput};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::OnceCell;
use url::Url;

/// Places per identification query.
const GROUP: usize = 100;
/// Times a place marked `retry` is read, the first one included.
const ATTEMPTS: u64 = 3;
/// Characters under which a page after the first one says nothing.
const NOTHING_BELOW: usize = 100;
/// Pages shared by several places, such as the visitor page of a heritage agency.
const SHARED_PAGES: usize = 300;

struct Job {
    id: Value,
    line: usize,
    place: PlaceInput,
    /// The answer of an earlier run that deserved another try.
    before: Option<Value>,
}

struct Reader {
    fetcher: Fetcher,
    pages: Mutex<HashMap<String, Arc<OnceCell<Arc<FetchedPage>>>>>,
    pages_per_place: usize,
    page_chars: usize,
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

/// Open the output for this process alone and read what it already answers: the last line of each
/// id. A line cut short by an interruption is removed.
fn resume(file: &mut File) -> Result<HashMap<String, Value>> {
    if file.try_lock().is_err() {
        anyhow::bail!("another process is writing to it");
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    if whole < bytes.len() {
        file.set_len(whole as u64)?;
        file.seek(SeekFrom::End(0))?;
    }
    let mut rows = HashMap::new();
    for line in bytes[..whole]
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
    {
        let row: Value = serde_json::from_slice(line)
            .context("it holds something this command did not write")?;
        rows.insert(key(&row), row);
    }
    Ok(rows)
}

/// A line without a readable id is known by its number.
fn key(row: &Value) -> String {
    let id = &row["id"];
    if id.is_null() {
        format!("line {}", row["line"])
    } else {
        id.to_string()
    }
}

/// Which of two answers for a place is worth more.
fn worth(row: &Value) -> (usize, usize) {
    let order = [
        "error",
        "none",
        "ambiguous",
        "no_site",
        "unproven",
        "site",
        "official",
    ];
    let status = order.iter().position(|s| row["status"] == *s);
    let pages = ["pages", "unproven_pages"].map(|key| row[key].as_array().map_or(0, Vec::len));
    (status.unwrap_or(0), pages.iter().sum())
}

/// A failed second try never replaces a better answer, and tries are counted unless a registry was
/// down: that place has yet to be looked for everywhere.
fn after(mut row: Value, before: Option<Value>) -> Value {
    let down = !row["unavailable"].is_null();
    let tries = before
        .as_ref()
        .map_or(0, |b| b["attempts"].as_u64().unwrap_or(1))
        + u64::from(!down);
    let retry = down || tries < ATTEMPTS && row["retry"] == json!(true);
    if let Some(before) = before.filter(|b| worth(b) > worth(&row)) {
        let unavailable = row["unavailable"].take();
        row = before;
        if down && row["search"]["outcome"].is_string() && row["search"]["outcome"] != "found" {
            row["search"]["outcome"] = json!("technical_failure");
        }
        row["unavailable"] = unavailable;
    }
    row["attempts"] = json!(tries);
    row["retry"] = json!(retry);
    if let Some(row) = row.as_object_mut() {
        row.retain(|key, value| key != "unavailable" || !value.is_null());
        row.retain(|key, value| key != "retry" || *value == json!(true));
    }
    row
}

pub async fn run(mut cfg: PirganoConfig, cache: CacheStore, output: Option<PathBuf>) -> Result<()> {
    let start = Instant::now();
    let limit = cfg.places_batch.concurrency.max(1);
    // Places waiting for a busy site must not hold up the others.
    let in_flight = limit * 4;
    cfg.fetch.robots_timeout_ms = cfg.places_batch.robots_timeout_ms;
    cfg.fetch.timeout_ms = cfg.fetch.timeout_ms.max(cfg.fetch.robots_timeout_ms);
    cfg.fetch.max_concurrency = in_flight;
    let (pages_per_place, page_chars) = (cfg.places_batch.pages, cfg.places_batch.page_chars);
    let identifier = PlaceIdentifier::new(cfg.places_batch.clone(), &cfg.general.user_agent)?;
    let reader = Arc::new(Reader {
        fetcher: Fetcher::new(Arc::new(cfg), cache)?.one_request_per_site(limit),
        pages: Mutex::default(),
        pages_per_place,
        page_chars,
    });

    let mut answered = HashMap::new();
    let mut out: Box<dyn Write> = match &output {
        Some(path) => {
            let options = File::options()
                .create(true)
                .read(true)
                .append(true)
                .open(path);
            let opened = options.map_err(anyhow::Error::from).and_then(|mut file| {
                answered = resume(&mut file)?;
                Ok(file)
            });
            Box::new(opened.with_context(|| path.display().to_string())?)
        }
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
    let mut seen = HashSet::new();
    let (mut skipped, mut repeated) = (0, 0);
    for (index, bytes) in std::io::stdin().lock().split(b'\n').enumerate() {
        let bytes = bytes?;
        if bytes.trim_ascii().is_empty() {
            continue;
        }
        let line = index + 1;
        let parsed = std::str::from_utf8(&bytes)
            .context("not UTF-8")
            .and_then(parse);
        let found = match &parsed {
            Ok((id, _)) => json!({"id": id, "line": line}),
            Err(error) => {
                let row = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
                json!({"id": row["id"], "line": line, "status": "error", "error": error.to_string()})
            }
        };
        let key = key(&found);
        if !seen.insert(key.clone()) {
            repeated += 1;
            continue;
        }
        let before = answered.remove(&key);
        if before.as_ref().is_some_and(|b| b["retry"] != json!(true)) {
            skipped += 1;
            continue;
        }
        match parsed {
            Ok((id, place)) => jobs.push(Job {
                id,
                line,
                place,
                before,
            }),
            Err(_) => write(&found)?,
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
                    let (id, line, before) = (job.id.clone(), job.line, job.before.clone());
                    // Its own task: whatever breaks on one page stays with that place.
                    let task = tokio::spawn(async move { reader.answer(job, found).await });
                    reading.push(async move { (id, line, before, task.await) });
                }
                None => open = false,
            },
            Some((id, line, before, answer)) = reading.next() => {
                let answer = answer.unwrap_or_else(|_| json!({
                    "id": id, "line": line, "status": "error", "error": "reading failed",
                }));
                write(&after(answer, before))?;
            }
        }
    }
    identify.await?;
    let seconds = start.elapsed().as_secs_f64();
    eprintln!("{total} places in {seconds:.1} s ({skipped} already answered)");
    if repeated > 0 {
        eprintln!("{repeated} lines repeated an id and were not read");
    }
    Ok(())
}

/// Sites where anybody can write about the place, never its own.
fn is_public_platform(url: &Url) -> bool {
    const PLATFORMS: &str = "wikipedia.org wikidata.org wikimedia.org wikivoyage.org wikimapia.org facebook.com \
         instagram.com twitter.com x.com youtube.com youtu.be tiktok.com tripadvisor.com \
         tripadvisor.es booking.com google.com goo.gl openstreetmap.org yelp.com foursquare.com \
         getyourguide.com viator.com airbnb.com expedia.com blogspot.com wordpress.com medium.com \
         atlasobscura.com minube.com linktr.ee web.archive.org";
    let host = url.host_str().unwrap_or("");
    PLATFORMS.split_whitespace().any(|p| {
        let left = host.strip_suffix(p);
        left.is_some_and(|h| h.is_empty() || h.ends_with('.'))
    })
}

fn same_address(a: &Url, b: &Url) -> bool {
    let plain = |u: &Url| {
        let rest = &u[url::Position::BeforeHost..url::Position::AfterQuery];
        let rest = rest.strip_prefix("www.").unwrap_or(rest).to_owned();
        // `/visit/` and `/visit`, `?` or not.
        rest.trim_end_matches(['/', '?']).to_owned()
    };
    plain(a) == plain(b)
}

/// Why a page could not be used, in one word that callers can group by.
fn cause(page: &FetchedPage) -> Option<String> {
    let error = page.error.as_deref().unwrap_or("");
    let cause = match page.status {
        FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified => return None,
        // Also when a site leads there: no page to read, now or later.
        FetchStatus::SsrfBlocked => "internal_address",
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

/// The page is not there, whoever asks.
fn is_gone(cause: &str) -> bool {
    matches!(cause, "http_404" | "http_410")
}

/// The site does not let programs in: insisting is of no use.
fn refuses(cause: &str) -> bool {
    let status = cause.strip_prefix("http_").and_then(|s| s.parse().ok());
    // Numbers past the standard ones, such as 999, are made up by guards.
    let no = status.is_some_and(|s: u16| (400..500).contains(&s) || s >= 600);
    matches!(cause, "blocked" | "robots_disallowed") || no && !temporary(cause) && !is_gone(cause)
}

/// The page is there and this reader could not make it out: it may hold the answer.
fn unreadable(cause: &str) -> bool {
    matches!(
        cause,
        "javascript" | "js_or_empty" | "too_large" | "unsupported_content"
    )
}

/// What a search came to, from the causes of its failures: whether to try again soon, much later
/// or when something new is known.
fn outcome(found: bool, retry: bool, failures: &[Value]) -> &'static str {
    let causes = || failures.iter().filter_map(|f| f["cause"].as_str());
    if found {
        "found"
    } else if retry || causes().any(|cause| temporary(cause) || unreadable(cause)) {
        "technical_failure"
    } else if causes().any(refuses) {
        "blocked"
    } else {
        "not_found"
    }
}

fn temporary(cause: &str) -> bool {
    matches!(
        cause,
        "rate_limited"
            | "timeout"
            | "robots_timeout"
            | "robots_unavailable"
            | "network"
            | "http_408"
            | "http_425"
            | "http_429"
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
                extract_schema: vec!["*".into()],
                versions: true,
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

    async fn answer(&self, job: Job, found: Identified) -> Value {
        let start = Instant::now();
        let place = PlaceNames::new(
            found.names.iter().map(String::as_str),
            found.towns.iter().map(String::as_str),
            found.operators.iter().map(String::as_str),
            job.place.r#type.as_deref(),
        )
        .at(job.place.lat.zip(job.place.lon))
        .contacts(found.contacts.iter().map(String::as_str))
        .around(
            found.around.iter().map(String::as_str),
            found.codes.iter().map(String::as_str),
        )
        // Without a registry that knows the place, the site has to say on its own where it is.
        .alone(found.identity.is_none());
        let mut visit = Visit {
            reader: self,
            place,
            languages: found.languages.clone(),
            read: Vec::new(),
            failures: Vec::new(),
            retry: false,
        };
        let mut place_names = vec![&job.place.name];
        for name in &job.place.aliases {
            if !place_names.contains(&name) {
                place_names.push(name);
            }
        }
        let mut candidates: Vec<(Url, &'static str)> = Vec::new();
        let mut proposed = Vec::new();
        let given = job.place.website.iter().map(|url| (url, "catalogue"));
        for (raw, by) in found
            .websites
            .iter()
            .map(|(url, by)| (url, *by))
            .chain(given)
        {
            let raw = raw.trim();
            let full = if raw.contains("://") {
                raw.to_owned()
            } else {
                format!("https://{raw}")
            };
            let Ok(url) = Url::parse(&full) else {
                visit.fail(raw, by, "invalid_url");
                continue;
            };
            if is_public_platform(&url) {
                visit.fail(raw, by, "public_platform");
                continue;
            }
            proposed.push((site_key(&url), by));
            if !candidates
                .iter()
                .any(|(known, _)| same_address(known, &url))
            {
                candidates.push((url, by));
            }
        }
        let mut row = json!({"id": job.id, "line": job.line, "identity": found.identity});
        let mut status = if found.ambiguous { "ambiguous" } else { "none" };
        let mut settled = false;
        let alone = found.identity.is_none();
        if alone && !candidates.is_empty() {
            // Nothing else ties these addresses to this place and not to a namesake.
            let list = candidates
                .iter()
                .map(|(url, by)| json!({"url": url.as_str(), "proposed_by": by}));
            row["candidates"] = list.collect();
        }
        let unasked = alone && (found.ambiguous || !found.unavailable.is_empty());
        let proposed_any = !candidates.is_empty();
        if !unasked {
            if !alone {
                status = "no_site";
            }
            if let Some(mut site) = visit.site(candidates, &proposed).await {
                let first = visit.local_version(&mut site).await;
                let pages = visit.pages(&mut site, first).await;
                if alone && !site.located {
                    visit.fail(site.at.as_str(), site.by, "place_not_confirmed");
                } else {
                    // It may be the site of a namesake: whoever wants its pages has to ask for them.
                    let mut key = "pages";
                    status = if site.official.is_some() {
                        "official"
                    } else if site.located {
                        "site"
                    } else {
                        key = "unproven_pages";
                        "unproven"
                    };
                    settled = site.official.is_some() && pages.len() > 1;
                    row["site"] = json!({
                        "url": site.at.as_str(), "proposed_by": site.by, "proof": site.proof,
                        "official_proof": site.official, "several_places": site.several,
                        "language": site.page.language,
                    });
                    row[key] = json!(pages);
                    if alone && let Some(row) = row.as_object_mut() {
                        row.remove("candidates");
                    }
                }
            }
        }
        row["status"] = json!(status);
        let read = row["pages"].is_array() || row["unproven_pages"].is_array();
        let articles = found.identity.as_ref();
        let articles = articles.is_some_and(|i| !i.articles.is_empty());
        let down = !found.unavailable.is_empty();
        let ends = if found.ambiguous && !down {
            "not_identifiable"
        } else {
            outcome(read || articles, down, &visit.failures)
        };
        let mut asked = json!(found.asked);
        if let Some(asked) = asked.as_array_mut() {
            asked.append(&mut visit.read);
        }
        let site = outcome(read, visit.retry, &visit.failures);
        row["search"] = json!({
            "outcome": ends, "names": place_names, "asked": asked,
            // Nobody looked at the site given for a place that may be another one.
            "site": if unasked && proposed_any { "not_asked" } else { site },
        });
        for (key, value) in [
            ("languages", json!(found.languages)),
            ("alternatives", json!(found.alternatives)),
            ("failures", json!(visit.failures)),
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
        if !settled && visit.retry {
            row["retry"] = json!(true);
        }
        row["elapsed_ms"] = json!(start.elapsed().as_millis() as u64);
        row
    }
}

/// An address that is about the place, and how sure that is.
struct Site {
    page: Arc<FetchedPage>,
    at: Url,
    by: &'static str,
    proof: Vec<String>,
    official: Option<String>,
    /// Something in it says where the place is, other than the name of the place.
    located: bool,
    /// The site covers other places too, so only what hangs from this page or names the place
    /// is about it.
    several: bool,
}

impl Site {
    /// It cannot be the site of a namesake.
    fn sure(&self) -> bool {
        self.official.is_some() || self.located
    }
}

/// The reading of one place.
struct Visit<'a> {
    reader: &'a Reader,
    place: PlaceNames,
    /// What is spoken there, the most local first.
    languages: Vec<String>,
    /// Every address asked for, when and what came of it.
    read: Vec<Value>,
    failures: Vec<Value>,
    retry: bool,
}

/// Sites say Norwegian, and Wikidata which of its two forms.
fn same_language(a: &str, b: &str) -> bool {
    let norwegian = |l: &str| matches!(l, "no" | "nb" | "nn");
    a == b || norwegian(a) && norwegian(b)
}

/// `de` for `de`, `DE-ch` and `de_CH`.
fn code(text: &str) -> Option<String> {
    let mut parts = text.split(['-', '_']);
    let two = |p: &str| p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic());
    let language = parts.next().filter(|p| two(p))?.to_lowercase();
    parts.all(two).then_some(language)
}

/// The language that an address says in its path or in its query: `/de/visit`, `/?lang=de`.
fn address_language(url: &Url) -> Option<String> {
    let first = url.path_segments().and_then(|mut parts| parts.next());
    let mut asked = url.query_pairs();
    let asked = asked.find(|(key, _)| matches!(key.as_ref(), "lang" | "language" | "hl"));
    code(&asked.map_or(first.unwrap_or("").to_owned(), |(_, code)| {
        code.into_owned()
    }))
}

/// The languages of two addresses that differ in nothing else, wherever they say it:
/// `/visit?idiom=gl` and `/visit?idiom=es`.
fn other_language(url: &Url, at: &Url) -> Option<String> {
    let parts = |url: &Url| -> Vec<(String, String)> {
        let path = url.path().trim_matches('/').split('/');
        let path = path.map(|part| (String::new(), part.to_owned()));
        let asked = url.query_pairs().into_owned();
        path.chain(asked).collect()
    };
    let (mut theirs, ours) = (parts(url), parts(at));
    // The address without a language is the one in the main language of the site.
    if theirs.len() == ours.len() + 1 && url.path() == at.path() {
        let (_, added) = theirs.pop()?;
        return code(&added).filter(|_| theirs == ours);
    }
    if theirs.len() != ours.len() {
        return None;
    }
    // Some say it twice: `/gl?idiom=gl` and `/es?idiom=es`.
    let mut found = None;
    for (their, our) in theirs.iter().zip(&ours).filter(|(a, b)| a != b) {
        let change = (code(&our.1)?, code(&their.1)?);
        if their.0 != our.0 || *found.get_or_insert_with(|| change.clone()) != change {
            return None;
        }
    }
    found.map(|(_, language)| language)
}

/// The path without the language it may start with.
fn plain_path(url: &Url) -> String {
    let path = url.path().trim_matches('/');
    let rest = path.split_once('/').map_or("", |(_, rest)| rest);
    let spoken = address_language(url).is_some() && url.query().is_none();
    (if spoken { rest } else { path }).to_lowercase()
}

/// The links to other pages of the same site.
fn links_within(page: &FetchedPage, at: &Url) -> impl Iterator<Item = (Url, String)> {
    let site = site_key(at);
    let links = page.links.iter();
    let links = links.filter_map(|l| Some((Url::parse(&l.url).ok()?, l.text.clone())));
    links.filter(move |(url, _)| site_key(url) == site && !place_page::is_session(url, url))
}

impl Visit<'_> {
    fn fail(&mut self, url: &str, by: &str, cause: &str) {
        self.retry |= temporary(cause);
        let failure = json!({"url": url, "proposed_by": by, "cause": cause});
        if !self.failures.contains(&failure) {
            self.failures.push(failure);
        }
    }

    /// A page of a site at the address where it stands today. Anything else is a failure.
    async fn read(&mut self, url: &Url, by: &str) -> Option<(Arc<FetchedPage>, Url)> {
        let known = self.failures.len();
        let answer = self.usable(url, by).await;
        let cause = self.failures.get(known).map(|f| f["cause"].clone());
        let result = match &answer {
            Some(_) => json!("read"),
            // The same failure is written down once.
            None => cause.unwrap_or(json!("failed")),
        };
        let row = json!({"url": url.as_str(), "proposed_by": by, "at": now(), "result": result});
        self.read.push(row);
        answer
    }

    async fn usable(&mut self, url: &Url, by: &str) -> Option<(Arc<FetchedPage>, Url)> {
        let page = self.reader.read(url).await;
        if let Some(cause) = cause(&page) {
            self.fail(url.as_str(), by, &cause);
            return None;
        }
        let at = Url::parse(&page.final_url).unwrap_or_else(|_| url.clone());
        let cause = if place_page::is_session(&at, url) {
            Some("session_address")
        } else if is_public_platform(&at) {
            Some("public_platform")
        } else {
            place_page::unusable(&page, &at)
        };
        if let Some(cause) = cause {
            self.fail(url.as_str(), by, cause);
            return None;
        }
        Some((page, at))
    }

    /// The link of a page about several places that leads to this one.
    fn own_link(&self, page: &FetchedPage, at: &Url) -> Option<Url> {
        links_within(page, at)
            .filter(|(url, text)| !same_address(url, at) && self.place.titled_by_link(url, text))
            .map(|(url, _)| url)
            .min_by_key(|url| (!self.place.named_by_path(url), url.as_str().len()))
    }

    /// The first address with proof of being official or, without one, the first that is about
    /// the place. An address that fails gives way to the next.
    async fn site(
        &mut self,
        candidates: Vec<(Url, &'static str)>,
        sites: &[(String, &str)],
    ) -> Option<Site> {
        let mut queue: VecDeque<_> = candidates
            .into_iter()
            .map(|(u, by)| (u, by, true))
            .collect();
        let mut second: Option<Site> = None;
        while let Some((url, by, may_follow)) = queue.pop_front() {
            if by == "catalogue"
                && let Some(known) = &mut second
            {
                // Its address may be on the page that says how to get there.
                if !known.sure() {
                    self.pages(known, None).await;
                }
                if known.sure() {
                    break;
                }
            }
            let Some((page, at)) = self.read(&url, by).await else {
                let cause = self.failures.last().map(|f| &f["cause"]);
                let gone = cause.is_some_and(|c| c.as_str().is_some_and(is_gone));
                let home = url.join("/").ok().filter(|_| gone);
                // The site may have moved its pages.
                if let Some(home) = home.filter(|h| {
                    !same_address(h, &url) && !queue.iter().any(|(u, ..)| same_address(u, h))
                }) {
                    queue.push_front((home, by, true));
                }
                continue;
            };
            let read = Page {
                url: &at,
                title: page.title.as_deref().unwrap_or(""),
                text: &page.content,
            };
            let key = site_key(&at);
            let proposed = |by: &str| sites.iter().any(|(site, who)| *site == key && *who == by);
            let both = proposed("wikidata") && proposed("openstreetmap");
            let registry = by != "catalogue";
            let official = registry
                .then(|| place_page::official_proof(&read, &self.place))
                .flatten()
                .or_else(|| both.then(|| "wikidata and openstreetmap give this site".to_owned()));
            let follow = |visit: &Self| may_follow.then(|| visit.own_link(&page, &at)).flatten();
            let land = self.place.is_open_land();
            let located = self.place.located_by(&page);
            let judged =
                if key != site_key(&url) && !proposed("wikidata") && !proposed("openstreetmap") {
                    Err("redirected_elsewhere")
                } else if place_page::is_news_or_event(&page, &at) {
                    Err("news_or_event")
                } else {
                    place_page::confirm(&read, &self.place, registry, located.as_deref())
                };
            let proof = match judged {
                Ok(proof) => proof,
                Err("does_not_name_the_place") if let Some(link) = follow(self) => {
                    queue.push_front((link, by, false));
                    continue;
                }
                Err(cause) => {
                    self.fail(url.as_str(), by, cause);
                    continue;
                }
            };
            // The site of a lake or a mountain belongs to someone who does something there.
            let own = self.place.has_site(&at)
                || place_page::is_home(&at) && self.place.named_in(read.title);
            let several = !own || land && official.is_none();
            if !own
                && place_page::is_home(&at)
                && let Some(link) = follow(self).filter(|l| self.place.named_by_path(l))
            {
                // The home page of whoever runs several places: its page on this one says more.
                queue.push_front((link, by, false));
            }
            let site = Site {
                page: page.clone(),
                at,
                by,
                proof,
                official,
                located: located.is_some(),
                several,
            };
            let better = |known: &Site| {
                let rank = |s: &Site| {
                    (
                        s.official.is_some(),
                        !(s.several && place_page::is_home(&s.at)),
                        s.sure(),
                    )
                };
                rank(&site) > rank(known)
            };
            if second.as_ref().is_none_or(better) {
                second = Some(site);
            }
            let done = second.as_ref().is_some_and(|s| s.official.is_some());
            if done && queue.front().is_none_or(|(_, _, follows)| *follows) {
                break;
            }
        }
        second
    }

    /// How local the language of a page is: 0 for the most local one.
    fn locality(&self, page: &FetchedPage) -> Option<usize> {
        let language = page.language.as_deref()?;
        let mut own = self.languages.iter();
        own.position(|own| same_language(language, own))
    }

    /// The address of the same page in the first language of the place that the site has, if it is
    /// more local than the one of the page.
    fn local_address(&self, page: &FetchedPage, at: &Url) -> Option<Url> {
        let site = site_key(at);
        let declared = page.versions.iter().filter_map(|v| {
            let language = v.language.split(['-', '_']).next()?.to_lowercase();
            Some((language, Url::parse(&v.url).ok()?))
        });
        let declared: Vec<_> = declared.collect();
        // Many sites declare nothing and have a menu of languages.
        let linked = links_within(page, at).filter_map(|(url, _)| {
            let same = plain_path(&url) == plain_path(at);
            let said = same.then(|| address_language(&url)).flatten();
            Some((said.or_else(|| other_language(&url, at))?, url))
        });
        let all: Vec<_> = declared.into_iter().chain(linked).collect();
        let more = self.locality(page).unwrap_or(self.languages.len());
        self.languages.iter().take(more).find_map(|wanted| {
            let mut found = all.iter().filter(|(language, url)| {
                same_language(language, wanted) && site_key(url) == site && !same_address(url, at)
            });
            found.next().map(|(_, url)| url.clone())
        })
    }

    /// Change the page of the site for the one in the language of the place, if there is one and
    /// it passes the same checks. Returns the one that was there.
    async fn local_version(&mut self, site: &mut Site) -> Option<(Arc<FetchedPage>, Url)> {
        let url = self.local_address(&site.page, &site.at)?;
        let (page, at) = self.read(&url, "site").await?;
        let located = self.place.located_by(&page);
        let read = Page {
            url: &at,
            title: page.title.as_deref().unwrap_or(""),
            text: &page.content,
        };
        let registry = site.by != "catalogue";
        let elsewhere = site_key(&at) != site_key(&site.at) || same_address(&at, &site.at);
        let gained = match (self.locality(&page), self.locality(&site.page)) {
            (Some(new), Some(old)) => new < old,
            (new, _) => new.is_some(),
        };
        if elsewhere || !gained || place_page::is_news_or_event(&page, &at) {
            return None;
        }
        let mut proof =
            place_page::confirm(&read, &self.place, registry, located.as_deref()).ok()?;
        // What the other version said about where it is still holds.
        if located.is_none() {
            let named = |p: &&String| {
                ["title: ", "text: ", "host: "]
                    .iter()
                    .any(|k| p.starts_with(k))
            };
            proof.extend(site.proof.iter().filter(|p| !named(p)).cloned());
        }
        site.located |= located.is_some();
        site.proof = proof;
        let before = std::mem::replace(&mut site.page, page);
        Some((before, std::mem::replace(&mut site.at, at)))
    }

    /// The page that identified the site and the best ones for a visitor, a new topic each time.
    /// `other`: the same page in another language, for what this one lacks.
    async fn pages(
        &mut self,
        site: &mut Site,
        other: Option<(Arc<FetchedPage>, Url)>,
    ) -> Vec<Value> {
        let limit = self.reader.pages_per_place.max(1);
        let mut located = None;
        let home = place_page::is_home(&site.at);
        let roots = [Some(&site.at), other.as_ref().map(|(_, at)| at)];
        let roots = roots.into_iter().flatten();
        let prefixes: Vec<String> = roots
            .map(|at| format!("{}/", at.path().trim_end_matches('/')))
            .collect();
        let several_places = site.several;
        let inside = |url: &Url| {
            !several_places || !home && prefixes.iter().any(|p| url.path().starts_with(p))
        };
        let mut links = rank_visit_links(links_within(&site.page, &site.at), &site.at);
        if let Some((page, at)) = &other {
            let known: HashSet<&str> = links.iter().flat_map(|l| l.topics.clone()).collect();
            let more = rank_visit_links(links_within(page, at), at).into_iter();
            links.extend(more.filter(|l| {
                let mut topics = l.topics.iter();
                topics.any(|t| VISIT.contains(t) && !known.contains(t))
            }));
        }
        // Whoever runs several places may give the hours and prices of all of them on one page.
        let shared = |l: &VisitLink, covered: &HashSet<&str>| {
            let mut topics = l.topics.iter();
            topics.any(|t| matches!(*t, "hours" | "prices") && !covered.contains(t))
        };
        let place = self.place.clone();
        let own = |l: &VisitLink| inside(&l.url) || place.named_by_link(&l.url, &l.text);
        links.retain(|l| {
            l.topics.iter().any(|t| VISIT.contains(t)) && (own(l) || shared(l, &HashSet::new()))
        });
        let (spoken, here) = (self.languages.clone(), address_language(&site.at));
        let foreign = |url: &Url| {
            let language = address_language(url);
            language.is_some_and(|l| {
                Some(&l) != here.as_ref() && !spoken.iter().any(|own| same_language(&l, own))
            })
        };
        links.sort_by_cached_key(|l| (!own(l), foreign(&l.url)));
        let mut seen = HashSet::new();
        let mut covered = HashSet::new();
        let mut read = vec![site.at.clone()];
        read.extend(other.as_ref().map(|(_, at)| at.clone()));
        let mut missed = 0;
        let timetable = |l: &VisitLink| l.topics.contains(&"hours");
        // Hours may have a page of their own. If not, they are wherever the site says a time.
        let elsewhere = links.iter().any(timetable);
        let mut out = vec![self.page(
            &site.page,
            "main",
            site.several && home,
            !elsewhere,
            &mut seen,
        )];
        while out.len() < limit {
            // One such page of each kind is enough.
            links.retain(|l| own(l) || shared(l, &covered));
            if links.is_empty() {
                break;
            }
            let fresh = |l: &VisitLink| {
                VISIT
                    .iter()
                    .find(|t| l.topics.contains(*t) && !covered.contains(*t))
                    .copied()
            };
            let hours = links.iter().position(timetable);
            let next = hours.filter(|_| !covered.contains("hours"));
            let next = next.or_else(|| links.iter().position(|l| fresh(l).is_some()));
            let next = next.unwrap_or(0);
            let link = links.remove(next);
            let role = fresh(&link)
                .or(link.topics.first().copied())
                .unwrap_or("visit");
            if read.iter().any(|known| same_address(known, &link.url)) {
                continue;
            }
            let Some((page, at)) = self.read(&link.url, "site").await else {
                missed += 1;
                if missed > 1 {
                    break;
                }
                continue;
            };
            let known = read.iter().any(|known| same_address(known, &at));
            let other = known || place_page::is_news_or_event(&page, &at);
            if site_key(&at) != site_key(&site.at) {
                self.fail(link.url.as_str(), "site", "redirected_elsewhere");
                continue;
            }
            read.push(link.url.clone());
            // A link may promise the place and lead to the common page of all of them.
            let title = page.title.as_deref().unwrap_or("");
            let own = inside(&at) || self.place.named_by_link(&at, title);
            if other || !own && !(shared(&link, &covered) && self.place.named_in(&page.content)) {
                missed += usize::from(!own);
                if missed > 1 {
                    break;
                }
                continue;
            }
            // Whoever runs several places may speak of another one here.
            let several = site.several && (home || !inside(&at));
            read.push(at);
            if !site.located && !several && located.is_none() {
                located = self.place.located_by(&page);
            }
            let whole = role == "hours" || !elsewhere;
            let page = self.page(&page, role, several, whole, &mut seen);
            // Some pages are nothing but a menu or a form.
            if page["content"].as_str().unwrap_or("").chars().count() >= NOTHING_BELOW {
                covered.extend(link.topics);
                out.push(page);
            }
        }
        site.located |= located.is_some();
        site.proof.extend(located);
        if let Some((page, _)) = other.filter(|_| out.len() < limit) {
            out.push(self.page(&page, "main", site.several && home, !elsewhere, &mut seen));
        }
        out
    }

    fn page(
        &self,
        page: &FetchedPage,
        role: &str,
        several: bool,
        whole: bool,
        seen: &mut HashSet<String>,
    ) -> Value {
        let limit = self.reader.page_chars;
        let most = if whole { limit * 2 } else { limit };
        let (content, cut) = place_page::worth_reading(&page.content, seen, limit, most);
        let mut out = json!({
            "url": page.url, "final_url": page.final_url, "status": page.status,
            "title": page.title, "language": page.language, "published_at": page.published_at, "content": content,
            "role": role, "several_places": several, "retrieved_at": now(),
        });
        if cut {
            out["cut"] = json!(true);
        }
        if !self.place.named_in(&page.content)
            && !self.place.named_in(page.title.as_deref().unwrap_or(""))
        {
            out["names_the_place"] = json!(false);
        }
        out
    }
}

/// What the pages after the first one are read for.
const VISIT: [&str; 4] = ["hours", "prices", "access", "visit"];

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_try_never_worsens_an_answer_and_there_are_few() {
        let good = json!({"id": 1, "status": "official", "pages": [{}], "retry": true});
        let bad = json!({"id": 1, "status": "none", "retry": true});
        let second = after(bad.clone(), Some(after(good, None)));
        assert_eq!(
            (&second["status"], &second["attempts"]),
            (&json!("official"), &json!(2))
        );
        assert_eq!(second["retry"], true);
        assert_eq!(after(bad, Some(second.clone()))["retry"], Value::Null);
        // A registry that is down spends no tries, however many there are.
        let down = json!({"id": 1, "status": "none", "unavailable": ["overpass: 504"]});
        let mut third = second;
        for _ in 0..5 {
            third = after(down.clone(), Some(third));
        }
        let fields = ["status", "attempts", "retry"].map(|k| third[k].clone());
        assert_eq!(fields, [json!("official"), json!(2), json!(true)]);
        let found = after(json!({"id": 1, "status": "site"}), Some(third));
        assert_eq!(
            (&found["retry"], &found["unavailable"]),
            (&Value::Null, &Value::Null)
        );
    }

    #[test]
    fn a_search_says_whether_it_can_be_repeated() {
        for (causes, retry, want) in [
            (&["http_404"][..], false, "not_found"),
            (&["does_not_name_the_place"], false, "not_found"),
            (&["javascript"], false, "technical_failure"),
            (&["js_or_empty"], false, "technical_failure"),
            (&["too_large"], false, "technical_failure"),
            (&["http_408"], false, "technical_failure"),
            (&["http_425"], false, "technical_failure"),
            (&["http_503"], false, "technical_failure"),
            (&["http_406"], false, "blocked"),
            (&["http_418"], false, "blocked"),
            (&["http_999"], false, "blocked"),
            (&["http_503", "http_999"], false, "technical_failure"),
            (&["http_410"], false, "not_found"),
            (&["http_403", "http_404"], false, "blocked"),
        ] {
            let failures: Vec<Value> = causes.iter().map(|c| json!({"cause": c})).collect();
            assert_eq!(outcome(false, retry, &failures), want, "{causes:?}");
            assert_eq!(outcome(true, retry, &failures), "found");
        }
    }

    #[test]
    fn a_link_to_the_same_page_says_its_language_wherever_it_can() {
        let at = |path: &str| Url::parse(&format!("https://a.example{path}")).unwrap();
        for (ours, theirs, language) in [
            ("/visit?idiom=gl", "/visit?idiom=es", Some("es")),
            ("/a/gl/visit", "/a/eu-ES/visit", Some("eu")),
            ("/a/gl?idiom=gl", "/a/es?idiom=es", Some("es")),
            ("/a/gl?idiom=gl", "/a/es?idiom=eu", None),
            ("/visit", "/visit?idiom=gl", Some("gl")),
            ("/visit", "/visit?page=2", None),
            ("/visit", "/hours?idiom=gl", None),
            ("/visit?idiom=gl", "/visit?idiom=gl", None),
            ("/visit?idiom=gl", "/hours?idiom=es", None),
            ("/visit?idiom=gl&p=es", "/visit?idiom=es&p=gl", None),
            ("/visit?p=12", "/visit?p=es", None),
        ] {
            let got = other_language(&at(theirs), &at(ours));
            assert_eq!(got.as_deref(), language, "{ours} {theirs}");
        }
    }

    #[test]
    fn an_output_has_one_writer() {
        let path = std::env::temp_dir().join(format!("pirgano-lock-{}", std::process::id()));
        let open = || {
            let mut options = File::options();
            options
                .create(true)
                .read(true)
                .append(true)
                .open(&path)
                .unwrap()
        };
        let mut first = open();
        assert!(resume(&mut first).unwrap().is_empty());
        assert!(resume(&mut open()).is_err());
        drop(first);
        assert!(resume(&mut open()).is_ok());
        std::fs::remove_file(&path).unwrap();
    }
}
