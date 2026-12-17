//! Opt-in web image engines (`web-images` feature): a small pool over Bing, Yandex and
//! DuckDuckGo Images, queried directly from the binary for the existing image search.
//!
//! Each engine is a separate source (`bing`, `yandex`, `duckduckgo`) or joins the pool (`web_images`).
//! Suspension, poisoning strikes, answer fingerprints and verification are shared here and
//! kept per engine in the cache store. Only image and page addresses come back, never copied
//! or proxied images. Licensing is always unknown.

pub(crate) mod bing;
pub(crate) mod duckduckgo;
mod name;
pub(crate) mod yandex;

use crate::providers::RawHit;
use crate::providers::poison::{POISON_STRIKES, looks_poisoned};
use async_trait::async_trait;
use chrono::Utc;
use futures::StreamExt;
use pirgano_core::{
    ImageHit, ImageLicense, ImageOrientation, MediaType, PirganoError, ProviderStat, Result,
};
use pirgano_fetch::{CacheStore, Fetcher};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::Instant as TokioInstant;
use tracing::debug;

pub(crate) const POOL_SOURCE: &str = "web_images";
pub(crate) const POOL_TIMEOUT: Duration = Duration::from_secs(13);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const VERIFY_BUDGET: Duration = Duration::from_secs(6);
const MAX_QUERY_CHARS: usize = 200;
const MAX_PAGE_BYTES: usize = 2_000_000;
const MAX_ITEM_CHARS: usize = 8_000;
/// Usable items kept from one page; name filtering runs on these.
const MAX_PARSED: usize = 40;
/// Items returned, or downloaded and checked, after name filtering.
const MAX_CANDIDATES: usize = 8;
const VERIFY_CONCURRENCY: usize = 4;
const MAX_IMAGE_BYTES: usize = 5_000_000;
const MAX_PIXELS: u64 = 12_000_000;
const MIN_WIDTH: u32 = 300;
const MIN_HEIGHT: u32 = 200;
pub(super) const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const SUSPENSION_STEPS: [i64; 3] = [300, 1_800, 7_200];
const STATE_TTL_SECS: u64 = 30 * 24 * 3_600;
const LAST_ANSWER_TTL_SECS: u64 = 7 * 24 * 3_600;
const ROTATION_KEY: &str = "web_images:rotation";
const MAX_URL_CHARS: usize = 2_048;

const BLOCKED_HOST_PARTS: [&str; 25] = [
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
    "yandex.",
    "yastatic",
    "avatars.mds",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineKind {
    DuckDuckGo,
    Bing,
    Yandex,
}

impl EngineKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Bing => "bing",
            Self::Yandex => "yandex",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "duckduckgo" => Some(Self::DuckDuckGo),
            "bing" => Some(Self::Bing),
            "yandex" => Some(Self::Yandex),
            _ => None,
        }
    }
}

/// Configured engines in order, ignoring unknown names and duplicates.
pub(crate) fn configured_engines(names: &[String]) -> Vec<EngineKind> {
    let mut out = Vec::new();
    for name in names {
        if let Some(engine) = EngineKind::from_name(name)
            && !out.contains(&engine)
        {
            out.push(engine);
        }
    }
    out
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

#[derive(Debug)]
pub(crate) struct RawItem {
    pub image_url: String,
    pub page_url: String,
    pub title: String,
    pub alt: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EngineError {
    Blocked(String),
    /// A 200 page with no result items: counted with relevance mismatches as a strike.
    Strike(String),
    Timeout,
    Failed(String),
}

#[derive(Debug)]
pub(super) enum FetchError {
    Oversized,
    Timeout,
    Failed(String),
}

pub(crate) struct PoolOutcome {
    pub hits: Vec<ImageHit>,
    pub stats: Vec<ProviderStat>,
}

#[derive(Debug, Clone)]
struct Endpoints {
    bing: String,
    yandex: String,
    duckduckgo_html: String,
    duckduckgo_json: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            bing: bing::DEFAULT_ENDPOINT.to_owned(),
            yandex: yandex::DEFAULT_ENDPOINT.to_owned(),
            duckduckgo_html: duckduckgo::DEFAULT_HTML_ENDPOINT.to_owned(),
            duckduckgo_json: duckduckgo::DEFAULT_JSON_ENDPOINT.to_owned(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct WebImages {
    client: Client,
    cache: CacheStore,
    downloader: Arc<dyn ImageDownloader>,
    clock: Arc<dyn Clock>,
    endpoints: Endpoints,
    request_timeout: Duration,
    market: String,
}

impl WebImages {
    pub(crate) fn new(cache: CacheStore, fetcher: Fetcher, market: &str) -> Result<Self> {
        Self::build(
            cache,
            Arc::new(FetcherDownloader { fetcher }),
            Arc::new(SystemClock),
            Endpoints::default(),
            REQUEST_TIMEOUT,
            market,
        )
    }

    fn build(
        cache: CacheStore,
        downloader: Arc<dyn ImageDownloader>,
        clock: Arc<dyn Clock>,
        endpoints: Endpoints,
        request_timeout: Duration,
        market: &str,
    ) -> Result<Self> {
        let client = Client::builder()
            .timeout(request_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .user_agent(BROWSER_USER_AGENT)
            .build()
            .map_err(|e| PirganoError::Http(format!("web images http client: {e}")))?;
        Ok(Self {
            client,
            cache,
            downloader,
            clock,
            endpoints,
            request_timeout,
            market: market.to_owned(),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_market(mut self, market: &str) -> Self {
        self.market = market.to_owned();
        self
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        cache: CacheStore,
        clock: Arc<dyn Clock>,
        downloader: Arc<dyn ImageDownloader>,
        endpoints: (&str, &str, &str, &str),
    ) -> Self {
        Self::for_test_with_timeout(cache, clock, downloader, endpoints, REQUEST_TIMEOUT)
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_timeout(
        cache: CacheStore,
        clock: Arc<dyn Clock>,
        downloader: Arc<dyn ImageDownloader>,
        endpoints: (&str, &str, &str, &str),
        request_timeout: Duration,
    ) -> Self {
        Self::build(
            cache,
            downloader,
            clock,
            Endpoints {
                bing: endpoints.0.to_owned(),
                yandex: endpoints.1.to_owned(),
                duckduckgo_html: endpoints.2.to_owned(),
                duckduckgo_json: endpoints.3.to_owned(),
            },
            request_timeout,
            "en-US",
        )
        .expect("test web images client")
    }

    pub(crate) async fn search_pool(
        &self,
        engine_names: &[String],
        rotate: bool,
        query: &str,
        verify: bool,
        subject: Option<&str>,
    ) -> PoolOutcome {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return PoolOutcome {
                hits: Vec::new(),
                stats: vec![provider_stat(
                    POOL_SOURCE,
                    "skipped",
                    0,
                    0,
                    Some(if query.is_empty() {
                        "empty query".to_owned()
                    } else {
                        "query longer than 200 characters".to_owned()
                    }),
                )],
            };
        }
        let engines = configured_engines(engine_names);
        if engines.is_empty() {
            return PoolOutcome {
                hits: Vec::new(),
                stats: vec![provider_stat(
                    POOL_SOURCE,
                    "skipped",
                    0,
                    0,
                    Some(
                        "no known engines are listed in [providers.web_images] engines".to_owned(),
                    ),
                )],
            };
        }
        let deadline = TokioInstant::now() + POOL_TIMEOUT;
        let order = if rotate {
            let cursor = self.rotation_cursor().await;
            self.save_rotation(cursor.saturating_add(1)).await;
            let start = (cursor as usize) % engines.len();
            (0..engines.len())
                .map(|offset| engines[(start + offset) % engines.len()])
                .collect::<Vec<_>>()
        } else {
            engines
        };
        let mut stats = Vec::new();
        let mut hits = Vec::new();
        for engine in order {
            if TokioInstant::now() >= deadline {
                break;
            }
            let started = Instant::now();
            let outcome = self
                .run_engine(engine, query, verify, subject, deadline)
                .await;
            let elapsed = started.elapsed().as_millis() as u64;
            let ok = outcome.status == "ok";
            let count = outcome.hits.len();
            stats.push(provider_stat(
                engine.name(),
                &outcome.status,
                count,
                elapsed,
                with_market(engine, outcome.error, &self.market),
            ));
            if ok {
                hits = outcome.hits;
                break;
            }
        }
        PoolOutcome { hits, stats }
    }

    pub(crate) async fn search_engine(
        &self,
        engine: EngineKind,
        query: &str,
        verify: bool,
        subject: Option<&str>,
    ) -> PoolOutcome {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return PoolOutcome {
                hits: Vec::new(),
                stats: vec![provider_stat(
                    engine.name(),
                    "skipped",
                    0,
                    0,
                    Some(if query.is_empty() {
                        "empty query".to_owned()
                    } else {
                        "query longer than 200 characters".to_owned()
                    }),
                )],
            };
        }
        let deadline = TokioInstant::now() + POOL_TIMEOUT;
        let started = Instant::now();
        let outcome = self
            .run_engine(engine, query, verify, subject, deadline)
            .await;
        let elapsed = started.elapsed().as_millis() as u64;
        let ok = outcome.status == "ok";
        let count = outcome.hits.len();
        let stats = vec![provider_stat(
            engine.name(),
            &outcome.status,
            count,
            elapsed,
            with_market(engine, outcome.error, &self.market),
        )];
        let hits = if ok { outcome.hits } else { Vec::new() };
        PoolOutcome { hits, stats }
    }

    async fn run_engine(
        &self,
        engine: EngineKind,
        query: &str,
        verify: bool,
        subject: Option<&str>,
        deadline: TokioInstant,
    ) -> Trial {
        let name = engine.name();
        let now = self.clock.now_secs();
        let state = self.load_state(name).await;
        if state.suspended_until > now {
            let remaining = state.suspended_until - now;
            return Trial::failure(
                "suspended",
                format!("suspended for {remaining}s after a block"),
            );
        }
        let fetched = match engine
            .fetch(
                &self.client,
                &self.endpoints,
                query,
                deadline,
                self.request_timeout,
                &self.market,
            )
            .await
        {
            Ok(items) => items,
            Err(EngineError::Blocked(reason)) => {
                let step = self.note_block(name).await;
                return Trial::failure("blocked", format!("{reason}; suspended for {step}s"));
            }
            Err(EngineError::Strike(reason)) => {
                if let Some(step) = self.note_poison_mismatch(name).await {
                    return Trial::failure(
                        "blocked",
                        format!(
                            "{reason} ({POISON_STRIKES}/{POISON_STRIKES} in a row); suspended for {step}s"
                        ),
                    );
                }
                let streak = self.load_state(name).await.poison_streak;
                return Trial::failure(
                    "blocked",
                    format!("{reason} ({streak}/{POISON_STRIKES} in a row)"),
                );
            }
            Err(EngineError::Timeout) => {
                return Trial::failure("timeout", "provider timeout");
            }
            Err(EngineError::Failed(reason)) => return Trial::failure("error", reason),
        };

        let returned = fetched.len();
        let (mut candidates, urls) = validate_items(fetched);
        let normalized_query = normalize_query(query);
        let previous = self.load_last_answer(name).await;
        let fingerprint_decoy = previous.as_ref().is_some_and(|previous| {
            clearly_different_queries(&previous.query, &normalized_query)
                && substantial_overlap(&previous.urls, &urls)
                && !names_the_query(query, &candidates)
        });
        if !urls.is_empty() {
            self.save_last_answer(name, &normalized_query, &urls).await;
        }
        if fingerprint_decoy {
            let step = self.note_block(name).await;
            return Trial::failure(
                "poisoned",
                format!(
                    "poisoned: image URLs shared with a different query; suspended for {step}s"
                ),
            );
        }

        let raw_hits: Vec<RawHit> = candidates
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
            if let Some(step) = self.note_poison_mismatch(name).await {
                return Trial::failure(
                    "poisoned",
                    format!(
                        "poisoned: results (top hits unrelated to the query, {POISON_STRIKES}/{POISON_STRIKES} in a row); suspended for {step}s"
                    ),
                );
            }
            let streak = self.load_state(name).await.poison_streak;
            return Trial::failure(
                "poisoned",
                format!(
                    "poisoned: results (top hits unrelated to the query, {streak}/{POISON_STRIKES} in a row)"
                ),
            );
        }

        self.note_good(name).await;
        if candidates.is_empty() && returned > 0 {
            return Trial::failure(
                "filtered",
                format!("none of {returned} results had a usable image address"),
            );
        }
        let subject = subject.map(str::trim).filter(|value| !value.is_empty());
        let mut dropped = 0usize;
        if engine == EngineKind::Yandex {
            if let Some(subject) = subject {
                let before = candidates.len();
                candidates.retain_mut(|candidate| {
                    let matched = name::subject_matches(
                        subject,
                        &candidate.title,
                        candidate.alt.as_deref(),
                        &candidate.page_url,
                        &candidate.image_url,
                    );
                    if matched {
                        candidate.name_match = Some(true);
                    }
                    matched
                });
                dropped = before - candidates.len();
                if candidates.is_empty() && dropped > 0 {
                    return Trial {
                        hits: Vec::new(),
                        status: "filtered".into(),
                        error: Some(format!(
                            "dropped {dropped} hits: no whole-word match for subject"
                        )),
                    };
                }
            } else {
                let terms = name::query_distinctive_terms(query);
                if !terms.is_empty() {
                    let before = candidates.len();
                    candidates.retain_mut(|candidate| {
                        let matched = name::query_terms_match(
                            &terms,
                            &candidate.title,
                            candidate.alt.as_deref(),
                            &candidate.page_url,
                            &candidate.image_url,
                        );
                        if matched {
                            candidate.name_match = Some(true);
                        }
                        matched
                    });
                    dropped = before - candidates.len();
                    if candidates.is_empty() && dropped > 0 {
                        return Trial {
                            hits: Vec::new(),
                            status: "filtered".into(),
                            error: Some(format!(
                                "dropped {dropped} hits: query terms did not match"
                            )),
                        };
                    }
                }
            }
        } else if let Some(subject) = subject {
            for candidate in &mut candidates {
                let matched = name::subject_matches(
                    subject,
                    &candidate.title,
                    candidate.alt.as_deref(),
                    &candidate.page_url,
                    &candidate.image_url,
                );
                candidate.name_match = Some(matched);
            }
            candidates.sort_by_key(|candidate| !candidate.name_match.unwrap_or(false));
        }
        if dropped > 0 {
            debug!("{name} images: dropped {dropped} hits without a name match");
        }
        candidates.truncate(MAX_CANDIDATES);
        let hits = if verify && !candidates.is_empty() {
            let checked = candidates.len();
            let verified = self.verify_candidates(engine, candidates, deadline).await;
            if verified.is_empty() {
                return Trial::failure(
                    "filtered",
                    format!("none of {checked} images passed the download check"),
                );
            }
            verified
        } else {
            candidates
                .into_iter()
                .map(|candidate| build_unverified_hit(engine, candidate))
                .collect()
        };
        Trial {
            hits,
            status: "ok".into(),
            error: None,
        }
    }

    async fn verify_candidates(
        &self,
        engine: EngineKind,
        candidates: Vec<Candidate>,
        deadline: TokioInstant,
    ) -> Vec<ImageHit> {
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
                    Some((
                        index,
                        build_verified_hit(engine, candidate, info, byte_size),
                    ))
                }
            })
            .buffer_unordered(VERIFY_CONCURRENCY);
        let mut stream = Box::pin(stream);
        let verify_deadline = deadline.min(TokioInstant::now() + VERIFY_BUDGET);
        let mut verified = Vec::new();
        loop {
            match tokio::time::timeout_at(verify_deadline, stream.next()).await {
                Ok(Some(Some(pair))) => verified.push(pair),
                Ok(Some(None)) => {}
                Ok(None) => break,
                Err(_) => break,
            }
        }
        verified.sort_by_key(|(index, _)| *index);
        verified.into_iter().map(|(_, hit)| hit).collect()
    }

    async fn load_state(&self, engine: &str) -> SuspensionState {
        self.cache
            .get_kv(&format!("web_images:{engine}:state"))
            .await
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    async fn save_state(&self, engine: &str, state: &SuspensionState) {
        if let Ok(raw) = serde_json::to_string(state) {
            self.cache
                .put_kv(&format!("web_images:{engine}:state"), &raw, STATE_TTL_SECS)
                .await;
        }
    }

    async fn note_block(&self, engine: &str) -> i64 {
        let mut state = self.load_state(engine).await;
        let step =
            SUSPENSION_STEPS[(state.blocks_in_a_row as usize).min(SUSPENSION_STEPS.len() - 1)];
        state.blocks_in_a_row = state.blocks_in_a_row.saturating_add(1);
        state.suspended_until = self.clock.now_secs().saturating_add(step);
        self.save_state(engine, &state).await;
        step
    }

    /// Returns the suspension step when the mismatch reaches `POISON_STRIKES`.
    async fn note_poison_mismatch(&self, engine: &str) -> Option<i64> {
        let mut state = self.load_state(engine).await;
        state.poison_streak = state.poison_streak.saturating_add(1);
        if state.poison_streak < POISON_STRIKES {
            self.save_state(engine, &state).await;
            return None;
        }
        state.poison_streak = 0;
        let step =
            SUSPENSION_STEPS[(state.blocks_in_a_row as usize).min(SUSPENSION_STEPS.len() - 1)];
        state.blocks_in_a_row = state.blocks_in_a_row.saturating_add(1);
        state.suspended_until = self.clock.now_secs().saturating_add(step);
        self.save_state(engine, &state).await;
        Some(step)
    }

    async fn note_good(&self, engine: &str) {
        let state = self.load_state(engine).await;
        if state != SuspensionState::default() {
            self.save_state(engine, &SuspensionState::default()).await;
        }
    }

    async fn load_last_answer(&self, engine: &str) -> Option<LastAnswer> {
        self.cache
            .get_kv(&format!("web_images:{engine}:last_answer"))
            .await
            .and_then(|raw| serde_json::from_str(&raw).ok())
    }

    async fn save_last_answer(&self, engine: &str, query: &str, urls: &[String]) {
        let answer = LastAnswer {
            query: query.to_owned(),
            urls: urls.to_vec(),
        };
        if let Ok(raw) = serde_json::to_string(&answer) {
            self.cache
                .put_kv(
                    &format!("web_images:{engine}:last_answer"),
                    &raw,
                    LAST_ANSWER_TTL_SECS,
                )
                .await;
        }
    }

    async fn rotation_cursor(&self) -> u64 {
        self.cache
            .get_kv(ROTATION_KEY)
            .await
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(0)
    }

    async fn save_rotation(&self, cursor: u64) {
        self.cache
            .put_kv(ROTATION_KEY, &cursor.to_string(), STATE_TTL_SECS)
            .await;
    }
}

impl EngineKind {
    async fn fetch(
        self,
        client: &Client,
        endpoints: &Endpoints,
        query: &str,
        deadline: TokioInstant,
        request_timeout: Duration,
        market: &str,
    ) -> std::result::Result<Vec<RawItem>, EngineError> {
        match self {
            Self::DuckDuckGo => {
                duckduckgo::fetch(
                    client,
                    &endpoints.duckduckgo_html,
                    &endpoints.duckduckgo_json,
                    query,
                    deadline,
                    request_timeout,
                )
                .await
            }
            Self::Bing => {
                bing::fetch(
                    client,
                    &endpoints.bing,
                    query,
                    deadline,
                    request_timeout,
                    market,
                )
                .await
            }
            Self::Yandex => {
                yandex::fetch(client, &endpoints.yandex, query, deadline, request_timeout).await
            }
        }
    }
}

/// Bing failures name the market, the first thing to check; a good answer has no error.
fn with_market(engine: EngineKind, error: Option<String>, market: &str) -> Option<String> {
    if engine != EngineKind::Bing {
        return error;
    }
    error.map(|error| format!("{error}; market {market}"))
}

struct Trial {
    hits: Vec<ImageHit>,
    status: String,
    error: Option<String>,
}

impl Trial {
    fn failure(status: &str, error: impl Into<String>) -> Self {
        Self {
            hits: Vec::new(),
            status: status.to_owned(),
            error: Some(error.into()),
        }
    }
}

fn provider_stat(
    provider: &str,
    status: &str,
    hits: usize,
    latency_ms: u64,
    error: Option<String>,
) -> ProviderStat {
    ProviderStat {
        provider: provider.to_owned(),
        status: status.to_owned(),
        hits,
        latency_ms,
        error,
        served_by: Vec::new(),
    }
}

pub(super) fn request_budget(
    deadline: TokioInstant,
    request_timeout: Duration,
) -> std::result::Result<Duration, EngineError> {
    let remaining = deadline.saturating_duration_since(TokioInstant::now());
    if remaining.is_zero() {
        Err(EngineError::Timeout)
    } else {
        Ok(remaining.min(request_timeout))
    }
}

pub(super) fn fetch_failure(error: FetchError) -> EngineError {
    match error {
        FetchError::Oversized => EngineError::Blocked("a results page over the size limit".into()),
        FetchError::Timeout => EngineError::Timeout,
        FetchError::Failed(reason) => EngineError::Failed(reason),
    }
}

/// One request through the browser-grade transport when it is active, else the plain
/// no-redirect client. Both paths enforce the timeout and streaming byte cap.
pub(super) async fn fetch_page(
    client: &Client,
    request: reqwest::Request,
    timeout: Duration,
    max_bytes: usize,
) -> std::result::Result<(u16, Vec<u8>), FetchError> {
    let work = async {
        #[cfg(feature = "web-engines")]
        if crate::providers::web_engines::transport::active() {
            return match crate::providers::web_engines::transport::send_limited(
                request, timeout, max_bytes,
            )
            .await
            {
                Ok(value) => Ok(value),
                Err(crate::providers::web_engines::transport::LimitedSendError::Oversized) => {
                    Err(FetchError::Oversized)
                }
                Err(crate::providers::web_engines::transport::LimitedSendError::Timeout) => {
                    Err(FetchError::Timeout)
                }
                Err(crate::providers::web_engines::transport::LimitedSendError::Failed(error)) => {
                    debug!("web images browser transport failed: {error}");
                    Err(FetchError::Failed("request failed".into()))
                }
            };
        }
        let response = client.execute(request).await.map_err(|error| {
            debug!("web images request failed: {error}");
            if error.is_timeout() {
                FetchError::Timeout
            } else {
                FetchError::Failed("request failed".into())
            }
        })?;
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(FetchError::Oversized);
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::with_capacity(32 * 1024);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                debug!("web images body read failed: {error}");
                if error.is_timeout() {
                    FetchError::Timeout
                } else {
                    FetchError::Failed("reading the results page failed".into())
                }
            })?;
            if body.len().saturating_add(chunk.len()) > max_bytes {
                return Err(FetchError::Oversized);
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, body))
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(FetchError::Timeout),
    }
}

#[derive(Debug)]
struct Candidate {
    image_url: String,
    page_url: String,
    title: String,
    alt: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    name_match: Option<bool>,
}

fn validate_items(raw_items: Vec<RawItem>) -> (Vec<Candidate>, Vec<String>) {
    let mut candidates = Vec::new();
    let mut urls = BTreeSet::new();
    let mut seen = HashSet::new();
    for raw in raw_items {
        let image_url = raw.image_url.trim();
        if !image_url.is_empty() {
            urls.insert(image_url.to_owned());
        }
        let Some(image) = valid_https_url(image_url) else {
            continue;
        };
        if valid_https_url(&raw.page_url).is_none() {
            continue;
        }
        if is_refused_host(image.host_str().unwrap_or_default()) {
            continue;
        }
        let image_url = image_url.to_owned();
        if !seen.insert(image_url.clone()) {
            continue;
        }
        if candidates.len() >= MAX_PARSED {
            continue;
        }
        let title = clean_text(&raw.title);
        let title = if title.is_empty() {
            "Untitled image".to_owned()
        } else {
            take_chars(&title, 300)
        };
        let alt = raw
            .alt
            .as_deref()
            .map(clean_text)
            .filter(|desc| !desc.is_empty())
            .map(|desc| take_chars(&desc, 240));
        candidates.push(Candidate {
            image_url,
            page_url: raw.page_url.trim().to_owned(),
            title,
            alt,
            width: raw.width,
            height: raw.height,
            name_match: None,
        });
    }
    (candidates, urls.into_iter().collect())
}

/// Entries with a dot match from a label boundary, so `bing.com` does not refuse `climbing.com`.
fn is_refused_host(host: &str) -> bool {
    let host = format!(".{}", host.to_ascii_lowercase());
    BLOCKED_HOST_PARTS.iter().any(|part| {
        if part.contains('.') {
            host.contains(&format!(".{part}"))
        } else {
            host.contains(part)
        }
    })
}

/// One of the top results names a word of the query. The same place searched under two names
/// shares images legitimately; a repeated decoy set does not name the new query.
fn names_the_query(query: &str, candidates: &[Candidate]) -> bool {
    let terms: Vec<String> = name::query_distinctive_terms(query)
        .into_iter()
        .filter(|term| !term.is_ascii() || term.len() >= 3)
        .collect();
    candidates.iter().take(5).any(|candidate| {
        terms.iter().any(|term| {
            name::subject_matches(
                term,
                &candidate.title,
                candidate.alt.as_deref(),
                &candidate.page_url,
                &candidate.image_url,
            )
        })
    })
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
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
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
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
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
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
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
            let width = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff) as u32;
            let height = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff) as u32;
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
    w.saturating_mul(h) <= MAX_PIXELS
        && w <= h.saturating_mul(3)
        && h.saturating_mul(10) <= w.saturating_mul(22)
}

fn build_hit(
    engine: EngineKind,
    candidate: Candidate,
    mime_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    byte_size: Option<u64>,
) -> ImageHit {
    let page_host = Url::parse(&candidate.page_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let attribution_text = format!(
        "License unknown: image linked from {page_host}; verify the page's terms before reuse."
    );
    let aspect_ratio = match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            Some(((f64::from(w) / f64::from(h)) * 100.0).round() / 100.0)
        }
        _ => None,
    };
    ImageHit {
        media_type: MediaType::Image,
        url: candidate.image_url,
        thumbnail_url: None,
        mime_type,
        width,
        height,
        aspect_ratio,
        orientation: ImageOrientation::from_dimensions(width, height),
        byte_size,
        title: candidate.title,
        alt: candidate.alt,
        source: engine.name().to_owned(),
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
        name_match: candidate.name_match,
    }
}

fn build_verified_hit(
    engine: EngineKind,
    candidate: Candidate,
    info: ImageInfo,
    byte_size: u64,
) -> ImageHit {
    build_hit(
        engine,
        candidate,
        Some(info.mime.to_owned()),
        Some(info.width),
        Some(info.height),
        Some(byte_size),
    )
}

fn build_unverified_hit(engine: EngineKind, candidate: Candidate) -> ImageHit {
    let (width, height) = (candidate.width, candidate.height);
    build_hit(engine, candidate, None, width, height, None)
}

#[cfg(test)]
mod tests;
