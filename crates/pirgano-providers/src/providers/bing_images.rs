//! Opt-in Bing Images source for the existing image search.
//!
//! One GET to Bing's image results page per search, read as HTML. Only image and page
//! addresses come back, never copied or proxied images. Licensing is always unknown.
//!
//! Blocks are detected, not retried: 403, 429, 503, redirects, oversized pages and pages
//! with no result items suspend the source for 5 minutes, then 30 minutes, then 2 hours.
//! Unrelated results (relevance mismatch) need three in a row; the same image set for a
//! clearly different query suspends at once. The suspension, streaks and the last answer's
//! URL set are persisted in the cache store so separate processes honour them.

use crate::providers::RawHit;
use crate::providers::poison::{POISON_STRIKES, looks_poisoned};
use async_trait::async_trait;
use chrono::Utc;
use futures::StreamExt;
use pirgano_core::{
    ImageHit, ImageLicense, ImageOrientation, MediaType, PirganoError, Result,
};
use pirgano_fetch::{CacheStore, Fetcher};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant as TokioInstant;
use tracing::debug;

pub(crate) const BING_IMAGES_URL: &str = "https://www.bing.com/images/async";
const PAGE_TIMEOUT: Duration = Duration::from_secs(6);
const VERIFY_BUDGET: Duration = Duration::from_secs(6);
/// Page fetch plus image verification plus a small margin for the outer search timeout.
pub(crate) const SOURCE_TIMEOUT: Duration = Duration::from_secs(13);
const MAX_QUERY_CHARS: usize = 200;
const MAX_PAGE_BYTES: usize = 2_000_000;
const MAX_ITEM_CHARS: usize = 8_000;
const MAX_CANDIDATES: usize = 8;
const VERIFY_CONCURRENCY: usize = 4;
const MAX_IMAGE_BYTES: usize = 5_000_000;
const MAX_PIXELS: u64 = 12_000_000;
const MIN_WIDTH: u32 = 300;
const MIN_HEIGHT: u32 = 200;
const BING_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const SUSPENSION_STEPS: [i64; 3] = [300, 1_800, 7_200];
const STATE_KEY: &str = "bing_images:state";
const LAST_ANSWER_KEY: &str = "bing_images:last_answer";
const STATE_TTL_SECS: u64 = 30 * 24 * 3_600;
const LAST_ANSWER_TTL_SECS: u64 = 7 * 24 * 3_600;
const MAX_URL_CHARS: usize = 2_048;

const BLOCKED_HOST_PARTS: [&str; 22] = [
    "facebook",
    "fbcdn",
    "instagram",
    "cdninstagram",
    "tiktok",
    "alamy",
    "gettyimages",
    "shutterstock",
    "istockphoto",
    "dreamstime",
    "123rf",
    "depositphotos",
    "lookaside",
    "googleusercontent",
    "gstatic",
    "ggpht",
    "google.",
    "pinimg",
    "pinterest",
    "bing.com",
    "bing.net",
    "msn.com",
];

/// Clock in Unix seconds. Tests inject a controllable clock.
pub(crate) trait Clock: Send + Sync {
    fn now_secs(&self) -> i64;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_secs(&self) -> i64 {
        Utc::now().timestamp()
    }
}

#[async_trait]
pub(crate) trait ImageDownloader: Send + Sync {
    async fn download(&self, url: &Url) -> Result<Vec<u8>>;
}

struct FetcherDownloader {
    fetcher: Fetcher,
}

#[async_trait]
impl ImageDownloader for FetcherDownloader {
    async fn download(&self, url: &Url) -> Result<Vec<u8>> {
        self.fetcher.fetch_guarded_media(url, MAX_IMAGE_BYTES).await
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct SuspensionState {
    #[serde(default)]
    blocks_in_a_row: u32,
    #[serde(default)]
    poison_streak: u32,
    #[serde(default)]
    suspended_until: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LastAnswer {
    query: String,
    urls: Vec<String>,
}

pub(crate) struct BingOutcome {
    pub hits: Vec<ImageHit>,
    pub status: String,
    pub error: Option<String>,
}

impl BingOutcome {
    fn failure(status: &str, error: impl Into<String>) -> Self {
        Self {
            hits: Vec::new(),
            status: status.to_owned(),
            error: Some(error.into()),
        }
    }
}

#[derive(Clone)]
pub(crate) struct BingImages {
    client: Client,
    cache: CacheStore,
    downloader: Arc<dyn ImageDownloader>,
    clock: Arc<dyn Clock>,
    endpoint: String,
}

impl BingImages {
    pub(crate) fn new(cache: CacheStore, fetcher: Fetcher) -> Result<Self> {
        Self::build(
            cache,
            Arc::new(FetcherDownloader { fetcher }),
            Arc::new(SystemClock),
            BING_IMAGES_URL.to_owned(),
        )
    }

    fn build(
        cache: CacheStore,
        downloader: Arc<dyn ImageDownloader>,
        clock: Arc<dyn Clock>,
        endpoint: String,
    ) -> Result<Self> {
        let client = Client::builder()
            .timeout(PAGE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .user_agent(BING_USER_AGENT)
            .build()
            .map_err(|e| PirganoError::Http(format!("bing images http client: {e}")))?;
        Ok(Self {
            client,
            cache,
            downloader,
            clock,
            endpoint,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        cache: CacheStore,
        clock: Arc<dyn Clock>,
        downloader: Arc<dyn ImageDownloader>,
        endpoint: String,
    ) -> Self {
        Self::build(cache, downloader, clock, endpoint).expect("test bing client")
    }

    pub(crate) async fn search(&self, query: &str) -> BingOutcome {
        let query = query.trim();
        if query.is_empty() {
            return BingOutcome::failure("skipped", "empty query");
        }
        if query.chars().count() > MAX_QUERY_CHARS {
            return BingOutcome::failure("skipped", "query longer than 200 characters");
        }

        let now = self.clock.now_secs();
        let state = self.load_state().await;
        if state.suspended_until > now {
            let remaining = state.suspended_until - now;
            return BingOutcome::failure(
                "suspended",
                format!("suspended for {remaining}s after a block"),
            );
        }

        let page = match tokio::time::timeout(PAGE_TIMEOUT, self.fetch_page(query)).await {
            Ok(page) => page,
            Err(_) => PageOutcome::Failed("request timed out".into()),
        };
        let body = match page {
            PageOutcome::Body(body) => body,
            PageOutcome::Blocked(reason) => {
                let step = self.note_block().await;
                return blocked_outcome("blocked", &reason, step);
            }
            PageOutcome::Failed(reason) => return BingOutcome::failure("error", reason),
        };

        let parsed = parse_page(&body);
        if !parsed.has_results {
            let step = self.note_block().await;
            return blocked_outcome("blocked", "a results page with no images", step);
        }

        let normalized_query = normalize_query(query);
        let previous = self.load_last_answer().await;
        let fingerprint_decoy = previous.as_ref().is_some_and(|previous| {
            clearly_different_queries(&previous.query, &normalized_query)
                && substantial_overlap(&previous.urls, &parsed.urls)
        });
        if !parsed.urls.is_empty() {
            self.save_last_answer(&normalized_query, &parsed.urls).await;
        }
        if fingerprint_decoy {
            let step = self.note_block().await;
            return blocked_outcome(
                "poisoned",
                "poisoned: image URLs shared with a different query",
                step,
            );
        }

        let raw_hits: Vec<RawHit> = parsed
            .candidates
            .iter()
            .map(|candidate| {
                RawHit::simple(
                    candidate.image_url.clone(),
                    candidate.title.clone(),
                    candidate.alt.clone().unwrap_or_default(),
                    None,
                )
            })
            .collect();
        if looks_poisoned(query, &raw_hits) {
            if let Some(step) = self.note_poison_mismatch().await {
                return blocked_outcome(
                    "poisoned",
                    &format!(
                        "poisoned: results (top hits unrelated to the query, {POISON_STRIKES}/{POISON_STRIKES} in a row)"
                    ),
                    step,
                );
            }
            let streak = self.load_state().await.poison_streak;
            return BingOutcome::failure(
                "poisoned",
                format!(
                    "poisoned: results (top hits unrelated to the query, {streak}/{POISON_STRIKES} in a row)"
                ),
            );
        }

        self.note_good().await;
        let hits = self.verify_candidates(parsed.candidates).await;
        BingOutcome {
            hits,
            status: "ok".into(),
            error: None,
        }
    }

    async fn fetch_page(&self, query: &str) -> PageOutcome {
        let builder = self
            .client
            .get(&self.endpoint)
            .query(&[
                ("q", query),
                ("first", "0"),
                ("count", "35"),
                ("mmasync", "1"),
                ("mkt", "en-US"),
                ("setlang", "en"),
            ])
            .header("accept-language", "en-US,en;q=0.9");
        let request = match builder.build() {
            Ok(request) => request,
            Err(_) => return PageOutcome::Failed("request build failed".into()),
        };

        #[cfg(feature = "web-engines")]
        if crate::providers::web_engines::transport::active() {
            return match crate::providers::web_engines::transport::send_limited(
                request,
                PAGE_TIMEOUT,
                MAX_PAGE_BYTES,
            )
            .await
            {
                Ok((status, body)) => classify_page(status, &body),
                Err(crate::providers::web_engines::transport::LimitedSendError::Oversized) => {
                    PageOutcome::Blocked("a results page over the size limit".into())
                }
                Err(crate::providers::web_engines::transport::LimitedSendError::Failed(error)) => {
                    debug!("bing images browser transport failed: {error}");
                    PageOutcome::Failed("request failed".into())
                }
            };
        }

        let response = match self.client.execute(request).await {
            Ok(response) => response,
            Err(error) => {
                debug!("bing images request failed: {error}");
                return PageOutcome::Failed(if error.is_timeout() {
                    "request timed out".into()
                } else {
                    "request failed".into()
                });
            }
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return classify_page(status, &[]);
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_PAGE_BYTES as u64)
        {
            return PageOutcome::Blocked("a results page over the size limit".into());
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::with_capacity(32 * 1024);
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    debug!("bing images body read failed: {error}");
                    return PageOutcome::Failed("reading the results page failed".into());
                }
            };
            if body.len().saturating_add(chunk.len()) > MAX_PAGE_BYTES {
                return PageOutcome::Blocked("a results page over the size limit".into());
            }
            body.extend_from_slice(&chunk);
        }
        classify_page(status, &body)
    }

    async fn verify_candidates(&self, mut candidates: Vec<Candidate>) -> Vec<ImageHit> {
        candidates.truncate(MAX_CANDIDATES);
        let downloader = self.downloader.clone();
        let stream = futures::stream::iter(candidates.into_iter().enumerate())
            .map(move |(index, candidate)| {
                let downloader = downloader.clone();
                async move {
                    let url = Url::parse(&candidate.image_url).ok()?;
                    let bytes = downloader.download(&url).await.ok()?;
                    let info = image_info(&bytes)?;
                    if !acceptable_shape(info.width, info.height) {
                        return None;
                    }
                    let byte_size = bytes.len() as u64;
                    Some((index, build_hit(candidate, info, byte_size)))
                }
            })
            .buffer_unordered(VERIFY_CONCURRENCY);
        let mut stream = Box::pin(stream);
        let deadline = TokioInstant::now() + VERIFY_BUDGET;
        let mut verified = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline, stream.next()).await {
                Ok(Some(Some(pair))) => verified.push(pair),
                Ok(Some(None)) => {}
                Ok(None) => break,
                Err(_) => break,
            }
        }
        verified.sort_by_key(|(index, _)| *index);
        verified.into_iter().map(|(_, hit)| hit).collect()
    }

    async fn load_state(&self) -> SuspensionState {
        self.cache
            .get_kv(STATE_KEY)
            .await
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    async fn save_state(&self, state: &SuspensionState) {
        if let Ok(raw) = serde_json::to_string(state) {
            self.cache.put_kv(STATE_KEY, &raw, STATE_TTL_SECS).await;
        }
    }

    async fn note_block(&self) -> i64 {
        let mut state = self.load_state().await;
        let step = SUSPENSION_STEPS
            [(state.blocks_in_a_row as usize).min(SUSPENSION_STEPS.len() - 1)];
        state.blocks_in_a_row = state.blocks_in_a_row.saturating_add(1);
        state.suspended_until = self.clock.now_secs().saturating_add(step);
        self.save_state(&state).await;
        step
    }

    /// Returns the suspension step when the mismatch reaches `POISON_STRIKES`.
    async fn note_poison_mismatch(&self) -> Option<i64> {
        let mut state = self.load_state().await;
        state.poison_streak = state.poison_streak.saturating_add(1);
        if state.poison_streak < POISON_STRIKES {
            self.save_state(&state).await;
            return None;
        }
        state.poison_streak = 0;
        let step = SUSPENSION_STEPS
            [(state.blocks_in_a_row as usize).min(SUSPENSION_STEPS.len() - 1)];
        state.blocks_in_a_row = state.blocks_in_a_row.saturating_add(1);
        state.suspended_until = self.clock.now_secs().saturating_add(step);
        self.save_state(&state).await;
        Some(step)
    }

    async fn note_good(&self) {
        let state = self.load_state().await;
        if state != SuspensionState::default() {
            self.save_state(&SuspensionState::default()).await;
        }
    }

    async fn load_last_answer(&self) -> Option<LastAnswer> {
        self.cache
            .get_kv(LAST_ANSWER_KEY)
            .await
            .and_then(|raw| serde_json::from_str(&raw).ok())
    }

    async fn save_last_answer(&self, query: &str, urls: &[String]) {
        let answer = LastAnswer {
            query: query.to_owned(),
            urls: urls.to_vec(),
        };
        if let Ok(raw) = serde_json::to_string(&answer) {
            self.cache
                .put_kv(LAST_ANSWER_KEY, &raw, LAST_ANSWER_TTL_SECS)
                .await;
        }
    }
}

fn blocked_outcome(status: &str, reason: &str, step: i64) -> BingOutcome {
    BingOutcome {
        hits: Vec::new(),
        status: status.to_owned(),
        error: Some(format!("{reason}; suspended for {step}s")),
    }
}

enum PageOutcome {
    Body(String),
    Blocked(String),
    Failed(String),
}

fn classify_page(status: u16, body: &[u8]) -> PageOutcome {
    match status {
        403 | 429 | 503 => PageOutcome::Blocked(format!("blocked HTTP {status}")),
        value if (300..400).contains(&value) => {
            PageOutcome::Blocked(format!("redirect HTTP {value}"))
        }
        value if !(200..300).contains(&value) => PageOutcome::Failed(format!("HTTP {value}")),
        _ => PageOutcome::Body(String::from_utf8_lossy(body).into_owned()),
    }
}

#[derive(Debug)]
struct Candidate {
    image_url: String,
    page_url: String,
    title: String,
    alt: Option<String>,
}

struct ParsedPage {
    has_results: bool,
    candidates: Vec<Candidate>,
    /// Every image URL carried by the result items, sorted and deduplicated.
    urls: Vec<String>,
}

fn parse_page(page: &str) -> ParsedPage {
    let attributes = item_attributes(page);
    let has_results = !attributes.is_empty();
    let mut candidates = Vec::new();
    let mut urls = BTreeSet::new();
    let mut seen = HashSet::new();
    for raw in attributes {
        let unescaped = html_unescape(raw);
        let Ok(value) = serde_json::from_str::<Value>(&unescaped) else {
            continue;
        };
        let Some(item) = value.as_object() else {
            continue;
        };
        let Some(image_url) = item.get("murl").and_then(Value::as_str) else {
            continue;
        };
        let image_url = image_url.trim();
        if !image_url.is_empty() {
            urls.insert(image_url.to_owned());
        }
        let Some(page_url) = item.get("purl").and_then(Value::as_str) else {
            continue;
        };
        let Some(image) = valid_https_url(image_url) else {
            continue;
        };
        if valid_https_url(page_url).is_none() {
            continue;
        }
        let image_host = image
            .host_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if BLOCKED_HOST_PARTS
            .iter()
            .any(|part| image_host.contains(part))
        {
            continue;
        }
        let image_url = image_url.to_owned();
        if !seen.insert(image_url.clone()) {
            continue;
        }
        if candidates.len() >= MAX_CANDIDATES {
            continue;
        }
        let title = item
            .get("t")
            .and_then(Value::as_str)
            .map(clean_text)
            .filter(|title| !title.is_empty())
            .map(|title| take_chars(&title, 300))
            .unwrap_or_else(|| "Untitled image".to_owned());
        let alt = item
            .get("desc")
            .and_then(Value::as_str)
            .map(clean_text)
            .filter(|desc| !desc.is_empty())
            .map(|desc| take_chars(&desc, 240));
        candidates.push(Candidate {
            image_url,
            page_url: page_url.trim().to_owned(),
            title,
            alt,
        });
    }
    ParsedPage {
        has_results,
        candidates,
        urls: urls.into_iter().collect(),
    }
}

/// The item pattern is ` m="..."`, one per result; an empty attribute still counts as a
/// result item for block detection.
fn item_attributes(page: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let needle = " m=\"";
    let mut rest = page;
    while let Some(index) = rest.find(needle) {
        let after = &rest[index + needle.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let raw = &after[..end];
        if !raw.is_empty() && raw.chars().count() <= MAX_ITEM_CHARS {
            out.push(raw);
        }
        rest = &after[end + 1..];
    }
    out
}

fn valid_https_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.chars().count() > MAX_URL_CHARS
        || raw.chars().any(|c| (c as u32) < 33 || c as u32 == 127)
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    if pirgano_fetch::ssrf::is_blocked_hostname(&host) {
        return None;
    }
    if host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok()
    {
        return None;
    }
    Some(url)
}

fn clean_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn take_chars(raw: &str, max: usize) -> String {
    raw.chars().take(max).collect()
}

fn html_unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut index = 0;
    while let Some(found) = raw[index..].find('&') {
        let start = index + found;
        out.push_str(&raw[index..start]);
        let rest = &raw[start..];
        if let Some(semicolon) = rest.find(';')
            && semicolon > 1
            && semicolon <= 16
            && rest.as_bytes()[1..semicolon].is_ascii()
        {
            let entity = &rest[1..semicolon];
            if let Some(decoded) = decode_entity(entity) {
                out.push(decoded);
                index = start + semicolon + 1;
                continue;
            }
        }
        out.push('&');
        index = start + 1;
    }
    out.push_str(&raw[index..]);
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "quot" | "QUOT" => return Some('"'),
        "amp" | "AMP" => return Some('&'),
        "lt" | "LT" => return Some('<'),
        "gt" | "GT" => return Some('>'),
        "apos" => return Some('\''),
        "nbsp" => return Some('\u{a0}'),
        _ => {}
    }
    let code = if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else if let Some(decimal) = entity.strip_prefix('#') {
        decimal.parse::<u32>().ok()?
    } else {
        return None;
    };
    char::from_u32(code)
}

fn normalize_query(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn query_terms(query: &str) -> HashSet<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn clearly_different_queries(previous: &str, current: &str) -> bool {
    if previous == current {
        return false;
    }
    let previous_terms = query_terms(previous);
    let current_terms = query_terms(current);
    if previous_terms.is_empty() || current_terms.is_empty() {
        return false;
    }
    !(previous_terms.is_subset(&current_terms) || current_terms.is_subset(&previous_terms))
}

fn substantial_overlap(previous: &[String], current: &[String]) -> bool {
    if previous.is_empty() || current.is_empty() {
        return false;
    }
    let previous: HashSet<&str> = previous.iter().map(String::as_str).collect();
    let shared = current
        .iter()
        .map(String::as_str)
        .filter(|url| previous.contains(url))
        .count();
    let smaller = previous.len().min(current.len());
    shared >= 3 && shared * 2 >= smaller
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ImageInfo {
    mime: &'static str,
    width: u32,
    height: u32,
}

fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return png_info(bytes);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return jpeg_info(bytes);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return webp_info(bytes);
    }
    None
}

fn png_info(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some(ImageInfo {
        mime: "image/png",
        width,
        height,
    })
}

fn jpeg_info(bytes: &[u8]) -> Option<ImageInfo> {
    let mut index = 2;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let marker = bytes[index];
        index += 1;
        if marker == 0xD8
            || marker == 0x01
            || (0xD0..=0xD7).contains(&marker)
        {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if index + 2 > bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        if length < 2 || index + length > bytes.len() {
            return None;
        }
        if (0xC0..=0xCF).contains(&marker)
            && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
        {
            if length < 7 || index + 7 > bytes.len() {
                return None;
            }
            let height = u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            if width == 0 || height == 0 {
                return None;
            }
            return Some(ImageInfo {
                mime: "image/jpeg",
                width,
                height,
            });
        }
        index += length;
    }
    None
}

fn webp_info(bytes: &[u8]) -> Option<ImageInfo> {
    let (width, height) = match &bytes[12..16] {
        b"VP8 " => {
            if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
                return None;
            }
            let width =
                (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff) as u32;
            let height =
                (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff) as u32;
            (width, height)
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes(bytes[21..25].try_into().ok()?);
            (
                (bits & 0x3fff).saturating_add(1),
                ((bits >> 14) & 0x3fff).saturating_add(1),
            )
        }
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
            let height = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
            (width, height)
        }
        _ => return None,
    };
    if width == 0 || height == 0 || width > 16_383 || height > 16_383 {
        return None;
    }
    Some(ImageInfo {
        mime: "image/webp",
        width,
        height,
    })
}

fn acceptable_shape(width: u32, height: u32) -> bool {
    if width < MIN_WIDTH || height < MIN_HEIGHT {
        return false;
    }
    let (w, h) = (u64::from(width), u64::from(height));
    w.saturating_mul(h) <= MAX_PIXELS && w <= h.saturating_mul(3) && h.saturating_mul(10) <= w.saturating_mul(22)
}

fn build_hit(candidate: Candidate, info: ImageInfo, byte_size: u64) -> ImageHit {
    let page_host = Url::parse(&candidate.page_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let attribution_text = format!(
        "License unknown: image linked from {page_host}; verify the page's terms before reuse."
    );
    ImageHit {
        media_type: MediaType::Image,
        url: candidate.image_url,
        thumbnail_url: None,
        mime_type: Some(info.mime.to_owned()),
        width: Some(info.width),
        height: Some(info.height),
        aspect_ratio: Some(
            ((f64::from(info.width) / f64::from(info.height)) * 100.0).round() / 100.0,
        ),
        orientation: ImageOrientation::from_dimensions(Some(info.width), Some(info.height)),
        byte_size: Some(byte_size),
        title: candidate.title,
        alt: candidate.alt,
        source: "bing".to_owned(),
        source_page_url: Some(candidate.page_url),
        license: ImageLicense {
            code: "unknown".to_owned(),
            url: None,
            commercial_ok: false,
            attribution_required: true,
            creator: None,
            attribution_text: Some(attribution_text),
        },
        tags: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
