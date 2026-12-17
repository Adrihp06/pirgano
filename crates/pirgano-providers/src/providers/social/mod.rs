//! Explicit-only social search. Direct requests go to a fixed platform origin.
//! An enabled web add-on can provide indexed links when the site sends a JS shell.
mod discover;
#[cfg(feature = "social-extract")]
mod source;
#[cfg(feature = "social-extract")]
pub use source::{extract_source, stream_media, stream_public_file, stream_thumbnail};
mod index;
use super::ProviderGroup;
pub(crate) use discover::Batch;
mod feeds;
mod gate;
mod pages;
mod youtube;

use super::{ProviderAnswer, ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::Utc;
use gate::{Gate, Turn};
use pirgano_core::{PirganoError, Result, SearchCategory};
use pirgano_fetch::{CacheStore, fetcher::retry_after_duration, robots::RobotsRules};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use url::Url;

const MAX_BYTES: usize = 6 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Site {
    Youtube,
    Tiktok,
    Instagram,
    Reddit,
}
use Site::*;

impl Site {
    fn name(self) -> &'static str {
        match self {
            Youtube => "youtube",
            Tiktok => "tiktok",
            Instagram => "instagram",
            Reddit => "reddit",
        }
    }

    fn accepts(self, url: &Url) -> bool {
        let domain = format!("{}.com", self.name());
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(|h| {
                h.strip_prefix("www.").unwrap_or(h) == domain
                    || matches!(
                        (self, h),
                        (Youtube, "m.youtube.com" | "youtu.be")
                            | (Reddit, "old.reddit.com")
                            | (Tiktok, "m.tiktok.com")
                    )
            })
    }

    fn indexed_url(self, raw: &str, terms: &str) -> Option<Url> {
        if !raw.starts_with("https://") {
            return None;
        }
        let url = self.target(raw)?;
        if self == Reddit && url.path().trim_end_matches('/').ends_with("/.rss") {
            return None;
        }
        if self == Reddit
            && terms.starts_with("r/")
            && !url
                .path()
                .to_ascii_lowercase()
                .starts_with(&format!("/{}/", terms.to_ascii_lowercase()))
        {
            return None;
        }
        Some(url)
    }

    fn target(self, query: &str) -> Option<Url> {
        let query = query.trim();
        let mut url = Url::parse(&format!("https://www.{}.com/", self.name())).ok()?;
        if query.contains("://") {
            let input = Url::parse(query).ok()?;
            if !self.accepts(&input) {
                return None;
            }
            let parts: Vec<_> = input.path().trim_matches('/').split('/').collect();
            // Parse known aliases locally. Never connect to a supplied host or follow an arbitrary redirect.
            if input.host_str() == Some("youtu.be") {
                let [id] = parts.as_slice() else { return None };
                if id.len() != 11 || !content_id(id) {
                    return None;
                }
                url.set_path("/watch");
                url.query_pairs_mut().append_pair("v", id);
                return Some(url);
            }
            match (self, parts.as_slice()) {
                (Tiktok, [who, "video", id])
                    if who.strip_prefix('@').is_some_and(handle)
                        && !id.is_empty()
                        && id.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    url.set_path(&format!("/{who}/video/{id}"))
                }
                (Instagram, [kind @ ("p" | "reel"), id]) if content_id(id) => {
                    url.set_path(&format!("/{kind}/{id}/"))
                }
                (Instagram, [user, kind @ ("p" | "reel"), id])
                    if handle(user) && content_id(id) =>
                {
                    url.set_path(&format!("/{kind}/{id}/"))
                }
                (Youtube, ["shorts" | "live" | "embed", id])
                    if id.len() == 11 && content_id(id) =>
                {
                    url.set_path("/watch");
                    url.query_pairs_mut().append_pair("v", id);
                }
                (Youtube, ["watch"]) => {
                    let mut ids = input.query_pairs().filter(|(k, _)| k == "v");
                    let (_, id) = ids.next()?;
                    if ids.next().is_some() || id.len() != 11 || !content_id(&id) {
                        return None;
                    }
                    url.set_path("/watch");
                    url.query_pairs_mut().append_pair("v", &id);
                }
                (Reddit, ["r", sub, "comments", id, ..]) if handle(sub) && handle(id) => {
                    url.set_path(&format!("{}/", input.path().trim_end_matches('/')))
                }
                _ => return None,
            }
        } else if let Some(user) = query.strip_prefix('@').filter(|_| self != Reddit) {
            if !handle(user) {
                return None;
            }
            url.set_path(&match self {
                Youtube => format!("/@{user}/videos"),
                Tiktok => format!("/@{user}"),
                Instagram => format!("/{user}/"),
                Reddit => unreachable!(),
            });
        } else if self == Reddit && query.starts_with("r/") {
            let sub = &query[2..];
            if !handle(sub) {
                return None;
            }
            url.set_path(&format!("/r/{sub}/"));
        } else if self == Instagram {
            let slug = query
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_lowercase();
            if slug.is_empty() {
                return None;
            }
            url.set_path(&format!("/popular/{slug}/"));
        } else {
            let (path, key) = match self {
                Youtube => ("/results", "search_query"),
                Reddit => ("/search/", "q"),
                _ => ("/search", "q"),
            };
            url.set_path(path);
            url.query_pairs_mut().append_pair(key, query);
        }
        Some(url)
    }
}

fn content_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn handle(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

enum Download {
    #[cfg(feature = "social-extract")]
    NoCdnPolicy,
    Body(Vec<u8>),
    Redirect(Url),
}

struct Social {
    site: Site,
    client: Client,
    gate: Gate,
    index_scope: String,
    index: Arc<index::Index>,
    indexes: Vec<Arc<dyn SearchProvider>>,
}

fn public_client(user_agent: &str) -> Result<Client> {
    Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .user_agent(user_agent)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| PirganoError::Http(e.to_string()))
}

pub(crate) fn register(
    providers: &mut Vec<Arc<dyn SearchProvider>>,
    cfg: &pirgano_core::PirganoConfig,
    cache: &CacheStore,
) -> Result<()> {
    // Share existing pacing, cooldowns and engine selection; no second web engine pool.
    let indexes: Vec<_> = providers
        .iter()
        .filter(|p| {
            cfg.providers.web_engines.social_fallback
                && matches!(
                    p.name(),
                    "web_engines" | "duckduckgo" | "bing" | "rightdao" | "seznam"
                )
        })
        .cloned()
        .collect();
    let user_agent = &cfg.general.user_agent;
    let index_scope = crate::engine::provider_fingerprint(&[], cfg);
    let client = public_client(user_agent)?;
    let index = index::Index::new(cache);
    for site in [Youtube, Tiktok, Instagram, Reddit] {
        providers.push(Arc::new(Social {
            site,
            client: client.clone(),
            gate: Gate::new(cache.clone(), user_agent),
            index_scope: index_scope.clone(),
            index: index.clone(),
            indexes: indexes.clone(),
        }));
    }
    providers.push(Arc::new(index::Local(index)));
    Ok(())
}

impl Social {
    fn error(&self, message: impl Into<String>) -> PirganoError {
        PirganoError::Provider {
            provider: self.site.name().into(),
            message: message.into(),
        }
    }

    async fn download(&self, turn: &mut Turn<'_>, url: &Url, robots: bool) -> Result<Download> {
        self.request(turn, url, robots, None).await
    }

    async fn request(
        &self,
        turn: &mut Turn<'_>,
        url: &Url,
        robots: bool,
        stream: Option<&mut (dyn std::io::Write + Send)>,
    ) -> Result<Download> {
        turn.before().await?;
        let mut request = self.client.get(url.clone());
        if stream.is_some() {
            request = request.timeout(std::time::Duration::from_secs(90));
        }
        let mut response = match request
            .header(
                "Accept",
                if stream.is_some() {
                    "video/mp4"
                } else if robots {
                    "text/plain"
                } else if url.path() == "/api/timedtext" || !self.site.accepts(url) {
                    "text/vtt, application/json, application/xml, text/plain, */*;q=0.1"
                } else if feeds::is_feed(url) {
                    "application/atom+xml, application/xml"
                } else {
                    "text/html"
                },
            )
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                turn.failed(0, None)?;
                return Err(self.error(e.without_url().to_string()));
            }
        };
        let status = response.status();
        let retry = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_after_duration(v, Utc::now()));
        // An accepted job, challenge or partial policy is not proof of permission.
        if robots && status.is_success() && !matches!(status.as_u16(), 200 | 204) {
            turn.failed(status.as_u16(), retry)?;
            return Err(self.error(format!("robots.txt unavailable (HTTP {status})")));
        }
        if !robots && status.is_success() && (status.as_u16() != 200 || retry.is_some()) {
            turn.failed(status.as_u16(), retry)?;
            return Err(self.error(format!("public page unavailable (HTTP {status})")));
        }
        if !robots
            && self.site == Youtube
            && retry.is_none()
            && matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
            && let Some(next) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|location| feeds::redirect(url, location))
        {
            return Ok(Download::Redirect(next));
        }
        #[cfg(feature = "social-extract")]
        if robots
            && self.site == Tiktok
            && source::cdn_policy_unavailable(url, status, response.headers())
        {
            return Ok(Download::NoCdnPolicy);
        }
        if !status.is_success() {
            if status.is_server_error()
                || status.is_redirection()
                || matches!(status.as_u16(), 403 | 408 | 429)
                || retry.is_some()
            {
                turn.failed(status.as_u16(), retry)?;
            } else if robots && matches!(status.as_u16(), 404 | 410) {
                return Ok(Download::Body(Vec::new()));
            }
            return Err(self.error(format!(
                "{}{}HTTP {status}{}",
                if status.as_u16() == 429 {
                    "paced: rate_limited "
                } else {
                    ""
                },
                if robots {
                    "robots.txt unavailable: "
                } else {
                    ""
                },
                if status.is_redirection() {
                    " (redirect, possibly login or consent required)"
                } else {
                    ""
                }
            )));
        }
        #[cfg(feature = "social-extract")]
        if let Some(writer) = stream {
            source::copy_stream(&mut response, writer, turn, true).await?;
            return Ok(Download::Body(Vec::new()));
        }
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if body.len() + chunk.len() > MAX_BYTES {
                        return Err(PirganoError::TooLarge {
                            max_bytes: MAX_BYTES,
                        });
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => return Ok(Download::Body(body)),
                Err(e) => {
                    turn.failed(0, None)?;
                    return Err(self.error(e.without_url().to_string()));
                }
            }
        }
    }

    async fn check_robots(&self, turn: &mut Turn<'_>, url: &Url) -> Result<()> {
        let robots = url
            .join("/robots.txt")
            .map_err(|e| self.error(e.to_string()))?;
        let key = format!("social:robots:{}:{}", self.gate.token, robots);
        let text = match self.gate.cache.get_kv(&key).await {
            Some(s) => s,
            None => {
                let bytes = match self.download(turn, &robots, true).await? {
                    Download::Body(bytes) => bytes,
                    Download::Redirect(_) => return Err(self.error("robots.txt redirect rejected")),
                    // Never cache permission from a denied policy URL.
                    #[cfg(feature = "social-extract")]
                    Download::NoCdnPolicy => return Ok(()),
                };
                let text = String::from_utf8_lossy(&bytes)
                    .trim_start_matches('\u{feff}')
                    .to_owned();
                if text.trim_start().starts_with('<') {
                    turn.failed(0, None)?;
                    return Err(self.error("robots.txt returned HTML"));
                }
                self.gate.cache.put_kv(&key, &text, 3600).await;
                text
            }
        };
        let rules = RobotsRules::parse(&text, &self.gate.token);
        if !rules.is_allowed(&url[url::Position::BeforePath..]) {
            return Err(PirganoError::RobotsDisallowed(self.name().into()));
        }
        Ok(())
    }

    async fn direct(
        &self,
        url: &Url,
        limit: usize,
        deadline: Option<std::time::Instant>,
    ) -> Result<Vec<RawHit>> {
        // Hold the platform lock for its own requests and cache publication only.
        let mut turn = self.gate.enter(self.site).await?;
        let mut current = url.clone();
        let mut redirected = false;
        let (key, mut hits, stats) = loop {
            if let Err(err) = self.check_robots(&mut turn, &current).await {
                if matches!(err, PirganoError::RobotsDisallowed(_))
                    && let Some(feed) = feeds::alternative(self.site, &current, "")
                {
                    current = feed;
                    continue;
                }
                return Err(err);
            }
            let url = &current;
            let key = format!(
                "social:page:v8:{}:{:x}",
                self.gate.token,
                Sha256::digest(url.as_str())
            );
            if let Some(data) = self.gate.cache.get_kv(&key).await
                && let Ok(mut hits) = serde_json::from_str::<Vec<RawHit>>(&data)
            {
                hits.truncate(limit);
                return Ok(hits);
            }
            let body = match self.download(&mut turn, url, false).await? {
                Download::Body(body) => body,
                #[cfg(feature = "social-extract")]
                Download::NoCdnPolicy => return Err(self.error("expected a public page")),
                Download::Redirect(next) if !redirected => {
                    current = next;
                    redirected = true;
                    continue;
                }
                Download::Redirect(_) => return Err(self.error("too many public page redirects")),
            };
            let html = String::from_utf8_lossy(&body);
            let (hits, stats) = if feeds::is_feed(url) {
                (feeds::parse(self.site, url, &html, 100), None)
            } else {
                pages::extract(self.site, url, &html, 100)
            };
            if hits.is_empty() {
                // A 200 listing with no readable posts is not a site-wide block.
                // Keep normal spacing and any previous failure streak. Explicit
                // server backoff and challenges still take priority.
                let lower = html.to_ascii_lowercase();
                let listing = matches!(url.path(), "/search" | "/search/" | "/results")
                    || url.path().starts_with("/popular/")
                    || (self.site == Reddit && !url.path().contains("/comments/"));
                let challenge = [
                    "captcha",
                    "challenge-platform",
                    "consent.youtube.com/s",
                    "login_required",
                ]
                .iter()
                .any(|marker| lower.contains(marker));
                if !challenge && let Some(feed) = feeds::alternative(self.site, url, &html) {
                    current = feed;
                    continue;
                }
                if challenge || (!listing && !feeds::is_feed(url)) {
                    turn.failed(0, None)?;
                }
                return Err(self.error(
                "no readable public results in response (empty, restricted or JavaScript-only page)",
            ));
            }
            break (key, hits, stats);
        };
        let url = &current;
        turn.success()?;
        let verified_at = Utc::now();
        for hit in &mut hits {
            if let Some(source) = hit.social.as_mut() {
                source.verified_at = (hit.url == url.as_str()).then_some(verified_at);
            }
        }
        if self.site == Youtube
            && let Some(metrics) = &stats
        {
            hits[0].snippet = format!("{} views · {}", metrics.views, hits[0].snippet);
        }
        // A slow cache or index must not discard an already parsed result.
        // Leave the caller time to merge and return it, even on a cold database.
        let publish = async {
            let save = self
                .index
                .save(self.name(), self.name(), &hits, Some(url.as_str()), stats);
            let cache = async {
                if let Ok(data) = serde_json::to_string(&hits) {
                    self.gate.cache.put_kv(&key, &data, 300).await;
                }
            };
            let (result, ()) = tokio::join!(save, cache);
            if let Err(e) = result {
                tracing::warn!(%e,"could not save social metadata");
            }
        };
        let remaining = deadline.map_or(std::time::Duration::from_secs(2), |end| {
            end.saturating_duration_since(std::time::Instant::now())
                .saturating_sub(std::time::Duration::from_millis(100))
        });
        if tokio::time::timeout(remaining, publish).await.is_err() {
            tracing::warn!(
                site = self.name(),
                "social cache publication exceeded the request budget"
            );
        }
        hits.truncate(limit);
        Ok(hits)
    }
}

#[async_trait]
impl SearchProvider for Social {
    fn name(&self) -> &'static str {
        self.site.name()
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        Ok(self.search_report(q).await?.hits)
    }

    async fn search_report(&self, q: &ProviderQuery) -> Result<ProviderAnswer> {
        self.search_grouped(q, &ProviderGroup::default()).await
    }

    async fn search_grouped(
        &self,
        q: &ProviderQuery,
        group: &ProviderGroup,
    ) -> Result<ProviderAnswer> {
        let deadline = q
            .deadline
            .unwrap_or_else(|| std::time::Instant::now() + std::time::Duration::from_secs(5));
        tokio::time::timeout_at(deadline.into(), self.run(q, &group.social))
            .await
            .map_err(|_| self.error("paced: social request budget exhausted"))?
    }
}

impl Social {
    async fn run(&self, q: &ProviderQuery, batch: &Batch) -> Result<ProviderAnswer> {
        let url = feeds::target(self.site, &q.query)
            .or_else(|| self.site.target(&q.query))
            .ok_or_else(|| self.error("unsupported social URL or handle"))?;
        let err = match self.direct(&url, q.limit, q.deadline).await {
            Ok(hits) => {
                return Ok(ProviderAnswer {
                    hits,
                    served_by: vec![self.name()],
                    ..Default::default()
                });
            }
            Err(err) => err,
        };
        // Exact lookups must not silently return a different account or post.
        if self.indexes.is_empty() || q.query.starts_with('@') || q.query.contains("://") {
            return Err(err);
        }
        let mut answer = self.discover(q, batch).await;
        if !answer.hits.is_empty() {
            // Optional SQLite work and page verification must never cost us
            // the index results if the remaining deadline is short.
            let budget = q.deadline.map_or(std::time::Duration::from_secs(3), |d| {
                d.saturating_duration_since(std::time::Instant::now())
                    .saturating_sub(std::time::Duration::from_millis(50))
            });
            if !budget.is_zero() {
                let _ = tokio::time::timeout(budget, self.enrich(&mut answer, q)).await;
            }
            return Ok(answer);
        }
        Err(err)
    }
}

// Persist provenance without leaking untrusted strings into static lifetimes.
fn restore_index(data: &str, limit: usize) -> Option<ProviderAnswer> {
    let lists = serde_json::from_str::<Vec<(String, Vec<RawHit>)>>(data).ok()?;
    let mut answer = ProviderAnswer::default();
    for (name, hits) in lists {
        let source = ["duckduckgo", "bing", "rightdao", "seznam", "web_engines"]
            .into_iter()
            .find(|s| *s == name)?;
        answer.served_by.push(source);
        answer.hits.extend(hits.iter().cloned());
        answer.ranked_lists.push((source, hits));
    }
    answer.hits.truncate(limit);
    (!answer.hits.is_empty()).then_some(answer)
}

impl Social {
    fn filter_index(
        &self,
        answer: ProviderAnswer,
        source: &'static str,
        q: &ProviderQuery,
    ) -> ProviderAnswer {
        let mut out = ProviderAnswer::default();
        let lists = if answer.ranked_lists.is_empty() {
            vec![(source, answer.hits)]
        } else {
            answer.ranked_lists
        };
        for (engine, mut list) in lists {
            // Use the same post-only URL validation as direct lookup. This also
            // canonicalizes Shorts and drops tracking parameters before fusion.
            let mut seen = std::collections::HashSet::new();
            list.retain_mut(|hit| {
                let Some(url) = self.site.indexed_url(&hit.url, &q.query) else {
                    return false;
                };
                if !seen.insert(url.clone()) {
                    return false;
                }
                hit.url = url.to_string();
                hit.social = Some(Box::new(pirgano_core::SocialSource {
                    site: self.name().into(),
                    author: None,
                    origin: engine.into(),
                    access: pirgano_core::SocialAccess::Indexed,
                    verified_at: None,
                    stale: true,
                }));
                true
            });
            list.truncate(q.limit);
            if !list.is_empty() {
                out.served_by.push(engine);
                out.hits.extend(list.iter().cloned());
                out.ranked_lists.push((engine, list));
            }
        }
        out.hits.truncate(q.limit);
        out
    }
}

#[cfg(test)]
mod tests;
