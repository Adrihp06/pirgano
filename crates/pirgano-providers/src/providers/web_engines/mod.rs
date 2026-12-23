//! Opt-in "web engines" add-on: five secondary public web search engines queried directly from
//! the binary (no Docker, no SearXNG, no headless browser). Each engine has a `request` builder
//! and a pure `parse(body)` in its own module; this file holds the shared HTTP, pacing, cooldown
//! and block-detection logic.

pub mod bing;
pub mod duckduckgo;
pub mod mwmbl;
mod poison;
pub mod rightdao;
pub mod rotate;
pub mod seznam;
pub mod transport;

pub use rotate::{RotateStep, Rotation, WebEnginesRotator, probe_rotation};

use crate::providers::{ProviderAnswer, ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use pirgano_core::config::{WebEnginesConfig, WebEnginesMode};
use pirgano_core::{PirganoError, Result};
use reqwest::{Client, RequestBuilder};
use std::collections::HashSet;
use std::future::Future;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

const CHROME_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";
const SEC_CH_UA: &str =
    "\"Chromium\";v=\"142\", \"Google Chrome\";v=\"142\", \"Not_A Brand\";v=\"99\"";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    DuckDuckGo,
    Bing,
    Mwmbl,
    Seznam,
    RightDao,
}

pub const ALL_ENGINES: [Engine; 5] = [
    Engine::DuckDuckGo,
    Engine::Bing,
    Engine::Mwmbl,
    Engine::Seznam,
    Engine::RightDao,
];

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::DuckDuckGo => "duckduckgo",
            Engine::Bing => "bing",
            Engine::Mwmbl => "mwmbl",
            Engine::Seznam => "seznam",
            Engine::RightDao => "rightdao",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ALL_ENGINES.into_iter().find(|e| e.name() == name)
    }

    fn request(self, client: &Client, query: &str, lang: &str) -> RequestBuilder {
        match self {
            Engine::DuckDuckGo => duckduckgo::request(client, query, lang),
            Engine::Bing => bing::request(client, query, lang),
            Engine::Mwmbl => mwmbl::request(client, query, lang),
            Engine::Seznam => seznam::request(client, query, lang),
            Engine::RightDao => rightdao::request(client, query, lang),
        }
    }

    fn parse(self, body: &str) -> std::result::Result<Vec<RawHit>, String> {
        Ok(match self {
            Engine::DuckDuckGo => duckduckgo::parse(body),
            Engine::Bing => bing::parse(body),
            Engine::Mwmbl => return mwmbl::parse(body),
            Engine::Seznam => seznam::parse(body),
            Engine::RightDao => rightdao::parse(body),
        })
    }
}

/// Browser-like headers. `navigation` pages get document headers, JSON APIs get fetch headers.
fn browser_headers(
    builder: RequestBuilder,
    lang: &str,
    navigation: bool,
    site: &str,
) -> RequestBuilder {
    let b = builder
        .header("User-Agent", CHROME_UA)
        .header("Accept-Language", accept_language(lang))
        .header("Sec-CH-UA", SEC_CH_UA)
        .header("Sec-CH-UA-Mobile", "?0")
        .header("Sec-CH-UA-Platform", "\"Linux\"")
        .header("Sec-Fetch-Site", site);
    if navigation {
        b.header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        )
        .header("Upgrade-Insecure-Requests", "1")
        .header("Sec-Fetch-Dest", "document")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-User", "?1")
    } else {
        b.header("Accept", "application/json, text/plain, */*")
            .header("Sec-Fetch-Dest", "empty")
            .header("Sec-Fetch-Mode", "cors")
    }
}

fn accept_language(lang: &str) -> String {
    let primary = lang
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if primary.is_empty() || primary == "en" {
        "en-US,en;q=0.9".to_string()
    } else {
        let region = match primary.as_str() {
            "ja" => "JP",
            "ko" => "KR",
            "zh" => "CN",
            "uk" => "UA",
            "he" => "IL",
            "ar" => "SA",
            "fa" => "IR",
            "hi" => "IN",
            "el" => "GR",
            "sv" => "SE",
            "da" => "DK",
            "cs" => "CZ",
            "vi" => "VN",
            "nb" => "NO",
            "ca" | "eu" | "gl" => "ES",
            "es" | "fr" | "de" | "it" | "pt" | "nl" | "pl" | "ru" | "tr" | "ro" | "fi" | "hu"
            | "id" => &primary.to_ascii_uppercase(),
            _ => return format!("{primary},en;q=0.7"),
        };
        format!("{primary}-{region},{primary};q=0.9,en;q=0.7")
    }
}

/// Collapse whitespace runs (HTML text often contains newlines and indentation).
pub(crate) fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Accept only absolute http(s) URLs.
pub(crate) fn clean_http_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// True when `url` is on `domain` or one of its subdomains.
pub(crate) fn is_on_domain(url: &str, domain: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .is_some_and(|h| h == domain || h.ends_with(&format!(".{domain}")))
}

/// Standard base64 with the URL-safe alphabet; stops at the first `=`.
pub(crate) fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for c in s.bytes() {
        let v: u32 = match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Drop duplicate URLs (trailing-slash insensitive), keeping the first occurrence.
pub(crate) fn dedupe(hits: Vec<RawHit>) -> Vec<RawHit> {
    let mut seen = HashSet::new();
    hits.into_iter()
        .filter(|h| !h.title.is_empty() && !h.url.is_empty())
        .filter(|h| seen.insert(h.url.trim_end_matches('/').to_string()))
        .collect()
}

/// Phrases that only show up on challenge/captcha interstitials. Checked only when a 200 page
/// yielded zero results, so a normal results page that mentions "captcha" is never flagged.
const CAPTCHA_MARKERS: &[&str] = &[
    "g-recaptcha",
    "h-captcha",
    "challenge-platform",
    "cf-challenge",
    "anomaly-modal",
    "unusual traffic from your computer",
    "id=\"b_captcha",
    "captcha-form",
    "verify you are human",
    "are you a robot",
];

/// Successful page -> hits, or an error message. Messages starting with `rate_limited` or
/// `blocked` mark the engine as blocked (cooldown); anything else is a plain failure. A 200 page
/// whose results ignore the query (see `poison`) fails with `poisoned`, which the provider turns
/// into a cooldown only after `POISON_STRIKES` in a row (poisoning is often intermittent).
pub(crate) fn interpret(
    engine: Engine,
    status: u16,
    body: &str,
    query: &str,
) -> std::result::Result<Vec<RawHit>, String> {
    match status {
        429 => return Err("rate_limited HTTP 429".to_string()),
        403 | 202 => return Err(format!("blocked HTTP {status}")),
        s if !(200..300).contains(&s) => return Err(format!("HTTP {s}")),
        _ => {}
    }
    let parsed = engine.parse(body);
    if parsed.as_ref().map_or(true, Vec::is_empty) {
        let lower = body.to_ascii_lowercase();
        if let Some(marker) = CAPTCHA_MARKERS.iter().find(|m| lower.contains(*m)) {
            return Err(format!(
                "blocked: captcha/challenge page (marker '{marker}')"
            ));
        }
    }
    let hits = dedupe(parsed?);
    if poison::looks_poisoned(query, &hits) {
        return Err(format!(
            "{POISONED_PREFIX} results (top hits unrelated to the query)"
        ));
    }
    Ok(hits)
}

/// Prefix of a page whose results ignore the query.
pub(crate) const POISONED_PREFIX: &str = "poisoned";
/// Consecutive poisoned pages that put the engine in cooldown.
const POISON_STRIKES: u32 = 3;

/// Shared transport: one GET/POST, body read as text. Scraped engines go through the
/// browser-grade client when it is available (see `transport`); Mwmbl, an open API, never does.
pub(crate) async fn fetch(
    client: &Client,
    engine: Engine,
    query: &str,
    lang: &str,
) -> std::result::Result<(u16, String, Option<Duration>), String> {
    let builder = engine.request(client, query, lang);
    if engine != Engine::Mwmbl && transport::active() {
        let req = builder
            .build()
            .map_err(|e| format!("build request failed: {e}"))?;
        return transport::send(req)
            .await
            .map(|(status, body)| (status, body, None));
    }
    let mut resp = builder
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| pirgano_fetch::fetcher::retry_after_duration(h, chrono::Utc::now()));
    if engine == Engine::Mwmbl {
        // The public API returns JSON, not documents. No need to read denial or redirect bodies.
        if status != 200 {
            return Ok((status, String::new(), retry_after));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("read body failed: {e}"))?
        {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err("public index response too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return String::from_utf8(bytes)
            .map(|body| (status, body, retry_after))
            .map_err(|_| "invalid_public_index_json".into());
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("read body failed: {e}"))?;
    Ok((status, body, retry_after))
}

/// Engine names in the order `pirgano engines test all` reports them.
pub const ALL_ENGINES_NAMES: [&str; 5] = ["duckduckgo", "bing", "mwmbl", "seznam", "rightdao"];

type Limiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

pub struct WebEngineProvider {
    engine: Engine,
    client: Client,
    limiter: Limiter,
    cooldown: Duration,
    blocked_until: Mutex<Option<Instant>>,
    poison_streak: AtomicU32,
    /// Blocks since the last clean answer; sets the cooldown step (see `cooldown_for`).
    block_streak: AtomicU32,
}

/// First cooldown after a block. DuckDuckGo's 202 blocks are short: in a 60-search burst at one
/// search per 3 s they lasted 2-3 searches (~10 s) every ~30 (2026-12-11), so a flat 10-minute
/// cooldown lost the engine for most of a session.
const FIRST_COOLDOWN: Duration = Duration::from_secs(30);

/// Cooldown for the `streak`-th block in a row: 30 s, doubling each time, capped at `max`.
fn cooldown_for(streak: u32, max: Duration) -> Duration {
    let step = FIRST_COOLDOWN.saturating_mul(1u32 << streak.saturating_sub(1).min(10));
    step.min(max)
}

impl WebEngineProvider {
    fn new(engine: Engine, client: Client, min_interval_ms: u64, cooldown: Duration) -> Self {
        let period = Duration::from_millis(min_interval_ms.max(1));
        let quota = Quota::with_period(period)
            .expect("nonzero period")
            .allow_burst(NonZeroU32::new(1).expect("nonzero burst"));
        Self {
            engine,
            client,
            limiter: RateLimiter::direct(quota),
            cooldown,
            blocked_until: Mutex::new(None),
            poison_streak: AtomicU32::new(0),
            block_streak: AtomicU32::new(0),
        }
    }

    fn cooldown_left(&self) -> Option<Duration> {
        let guard = self.blocked_until.lock().unwrap_or_else(|e| e.into_inner());
        let until = (*guard)?;
        until.checked_duration_since(Instant::now())
    }

    /// Counts a poisoned page; true (and resets) when the streak reaches `POISON_STRIKES`.
    fn poison_strike(&self) -> bool {
        let n = self.poison_streak.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= POISON_STRIKES {
            self.poison_streak.store(0, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    fn enter_cooldown(&self) {
        self.enter_cooldown_for(None);
    }

    fn enter_cooldown_for(&self, retry_after: Option<Duration>) {
        let streak = self.block_streak.fetch_add(1, Ordering::Relaxed) + 1;
        let delay = cooldown_for(streak, self.cooldown).max(retry_after.unwrap_or_default());
        let now = Instant::now();
        let until = now
            .checked_add(delay)
            .unwrap_or(now + Duration::from_secs(3_153_600_000));
        let mut guard = self.blocked_until.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(guard.map_or(until, |existing| existing.max(until)));
    }
}

impl WebEngineProvider {
    // Pooled engines handle waiting in the rotator. Mwmbl is the standalone
    // index, so a busy slot there has no other pool member to fall back to.
    async fn acquire(&self, deadline: Option<Instant>) -> std::result::Result<(), String> {
        if let Some(left) = self.cooldown_left() {
            return Err(format!(
                "{COOLDOWN_SKIP_PREFIX}, {}s left",
                left.as_secs() + 1
            ));
        }
        let now = Instant::now();
        if deadline.is_some_and(|end| end <= now) {
            return Err(PACED_SKIP_MSG.into());
        }
        if self.limiter.check().is_ok() {
            return Ok(());
        }
        if self.engine != Engine::Mwmbl {
            return Err(PACED_SKIP_MSG.into());
        }
        let Some(end) = deadline else {
            return Err(PACED_SKIP_MSG.into());
        };
        // Keep enough time to read the response. A competing call can take
        // the next slot, so wait on the limiter itself, never a fixed sleep.
        let reserve = Duration::from_millis(300);
        let budget = end
            .saturating_duration_since(now)
            .saturating_sub(reserve)
            .min(Duration::from_millis(900));
        if budget.is_zero()
            || tokio::time::timeout(budget, self.limiter.until_ready())
                .await
                .is_err()
        {
            return Err("paced: no Mwmbl slot before deadline".into());
        }
        if self.cooldown_left().is_some() {
            return Err(COOLDOWN_SKIP_PREFIX.into());
        }
        if end.saturating_duration_since(Instant::now()) < reserve {
            return Err(PACED_SKIP_MSG.into());
        }
        Ok(())
    }

    async fn search_paced(&self, q: &ProviderQuery) -> std::result::Result<Vec<RawHit>, String> {
        self.acquire(q.deadline).await?;
        self.request(q).await
    }

    /// One real request, without the pacing check (the caller already holds a slot). Blocks and
    /// rate limits put the engine in cooldown.
    async fn request(&self, q: &ProviderQuery) -> std::result::Result<Vec<RawHit>, String> {
        let (status, body, retry_after) =
            fetch(&self.client, self.engine, &q.query, &q.lang).await?;
        match interpret(self.engine, status, &body, &q.query) {
            Ok(hits) => {
                self.poison_streak.store(0, Ordering::Relaxed);
                self.block_streak.store(0, Ordering::Relaxed);
                // Filtered searches need the complete parsed page before applying the limit.
                Ok(hits)
            }
            Err(msg) => {
                if msg.starts_with("rate_limited")
                    || msg.starts_with("blocked")
                    || status == 503 && retry_after.is_some()
                {
                    self.enter_cooldown_for(retry_after);
                } else if msg.starts_with(POISONED_PREFIX) && self.poison_strike() {
                    self.enter_cooldown();
                    return Err(format!("blocked: {msg}, {POISON_STRIKES} in a row"));
                }
                Err(msg)
            }
        }
    }
}

/// Message of a pacing skip (no request made).
pub(crate) const PACED_SKIP_MSG: &str = "paced: skipped non-blocking to preserve latency";
/// Prefix of a cooldown skip (no request made).
pub(crate) const COOLDOWN_SKIP_PREFIX: &str = "paced: cooldown active";

/// Keep time for fusion when a parallel engine stalls. In sequential mode,
/// reserve part of the first attempt for a second eligible index.
async fn scoped_request<T>(
    deadline: Option<Instant>,
    reserve_fallback: bool,
    request: impl Future<Output = std::result::Result<T, String>>,
) -> std::result::Result<T, String> {
    let Some(end) = deadline else {
        return request.await;
    };
    let remaining = end.saturating_duration_since(Instant::now());
    let mut budget = remaining.saturating_sub((remaining / 8).min(Duration::from_millis(50)));
    if reserve_fallback {
        budget -= (budget / 3).min(Duration::from_millis(800));
    }
    if budget.is_zero() {
        return Err("engine deadline reached".into());
    }
    tokio::time::timeout(budget, request)
        .await
        .map_err(|_| "engine request timed out".to_string())?
}

impl rotate::Member for WebEngineProvider {
    fn engine_name(&self) -> &'static str {
        self.engine.name()
    }

    fn is_cooling(&self) -> bool {
        self.cooldown_left().is_some()
    }

    fn try_search<'a>(
        &'a self,
        q: &'a ProviderQuery,
    ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a {
        self.search_paced(q)
    }

    fn until_ready(&self) -> impl Future<Output = ()> + Send + '_ {
        self.limiter.until_ready()
    }

    fn request<'a>(
        &'a self,
        q: &'a ProviderQuery,
    ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a {
        WebEngineProvider::request(self, q)
    }
}

#[async_trait]
impl SearchProvider for WebEngineProvider {
    fn name(&self) -> &'static str {
        self.engine.name()
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let mut hits = self
            .search_paced(q)
            .await
            .map_err(|message| PirganoError::Provider {
                provider: self.engine.name().into(),
                message,
            })?;
        hits.truncate(q.limit.max(1));
        Ok(hits)
    }

    async fn search_filtered(
        &self,
        q: &ProviderQuery,
        excluded: &[String],
        accept: &(dyn for<'hit> Fn(&'hit RawHit) -> bool + Sync),
    ) -> Result<ProviderAnswer> {
        if excluded
            .iter()
            .any(|e| e == self.name() || e == "web_engines")
        {
            return Ok(ProviderAnswer::default());
        }
        let mut hits = scoped_request(q.deadline, false, self.search_paced(q))
            .await
            .map_err(|message| PirganoError::Provider {
                provider: self.name().into(),
                message,
            })?;
        hits.retain(accept);
        hits.truncate(q.limit.max(1));
        Ok(ProviderAnswer {
            hits,
            ..Default::default()
        })
    }
}

/// One provider per enabled engine.
fn engine_members(client: &Client, cfg: &WebEnginesConfig) -> Vec<WebEngineProvider> {
    ALL_ENGINES
        .into_iter()
        .filter(|engine| engine.name() != STANDALONE)
        .filter_map(|engine| {
            let ec = cfg.engine(engine.name())?;
            ec.enabled.then(|| {
                let cooldown = Duration::from_secs(ec.cooldown_secs.unwrap_or(cfg.cooldown_secs));
                WebEngineProvider::new(engine, client.clone(), ec.min_interval_ms, cooldown)
            })
        })
        .collect()
}

/// Mwmbl is an open, non-profit index with a public JSON API, not a scraped results page, so it
/// runs as its own `mwmbl` provider whether or not the add-on is on, and never joins the pools.
/// It answered 131 of 139 searches and raised DCG@10 on general, tech and travel queries
/// (bench 2026-12-11, `general-search-bench/compare`).
const STANDALONE: &str = "mwmbl";

/// Providers for the add-on: the standalone `mwmbl` provider when enabled, plus, only when the
/// master switch is on, one `web_engines` rotator over the other enabled engines (`rotate`) or
/// one provider per engine (`all`).
pub fn build_providers(client: &Client, cfg: &WebEnginesConfig) -> Vec<Arc<dyn SearchProvider>> {
    transport::set_enabled(cfg.impersonate);
    let mut out: Vec<Arc<dyn SearchProvider>> = Vec::new();
    if cfg.mwmbl.enabled
        && let Ok(public_client) = Client::builder()
            .no_proxy()
            .user_agent(concat!("pirgano/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(8))
            .build()
    {
        let cooldown = Duration::from_secs(cfg.mwmbl.cooldown_secs.unwrap_or(cfg.cooldown_secs));
        out.push(Arc::new(WebEngineProvider::new(
            Engine::Mwmbl,
            public_client,
            cfg.mwmbl.min_interval_ms,
            cooldown,
        )));
    }
    if !cfg.enabled {
        return out;
    }
    let members = engine_members(client, cfg);
    match cfg.mode {
        WebEnginesMode::Rotate if members.is_empty() => {}
        WebEnginesMode::Rotate => out.push(Arc::new(WebEnginesRotator::new(members, cfg))),
        WebEnginesMode::All => out.extend(
            members
                .into_iter()
                .map(|m| Arc::new(m) as Arc<dyn SearchProvider>),
        ),
    }
    out
}

/// Result of one direct probe, used by `pirgano engines test`. Ignores the enable flags and pacing.
#[derive(Debug, Clone)]
pub struct ProbeReport {
    pub engine: &'static str,
    pub status: Option<u16>,
    pub latency_ms: u128,
    pub hits: Vec<RawHit>,
    /// Block reason or transport/parse failure; `None` on a clean answer.
    pub error: Option<String>,
}

/// Fetch and parse one engine directly. Builds its own client (15s timeout).
pub async fn probe_engine(
    engine: &str,
    query: &str,
    lang: &str,
) -> std::result::Result<ProbeReport, String> {
    let engine_kind =
        Engine::from_name(engine).ok_or_else(|| format!("unknown engine '{engine}'"))?;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let (status, error, hits) = match fetch(&client, engine_kind, query, lang).await {
        Ok((status, body, _)) => match interpret(engine_kind, status, &body, query) {
            Ok(hits) => (Some(status), None, hits),
            Err(msg) => (Some(status), Some(msg), Vec::new()),
        },
        Err(msg) => (None, Some(msg), Vec::new()),
    };
    Ok(ProbeReport {
        engine: engine_kind.name(),
        status,
        latency_ms: started.elapsed().as_millis(),
        hits,
        error,
    })
}

#[cfg(test)]
mod cooldown_tests {
    use super::*;

    #[tokio::test]
    async fn only_standalone_index_waits_for_an_available_slot() {
        let index =
            WebEngineProvider::new(Engine::Mwmbl, Client::new(), 40, Duration::from_secs(60));
        let end = Some(Instant::now() + Duration::from_secs(2));
        index.acquire(end).await.unwrap();
        index.acquire(end).await.unwrap();
        index.enter_cooldown();
        assert!(index.acquire(end).await.unwrap_err().contains("cooldown"));
        for engine in [Engine::Mwmbl, Engine::Bing] {
            let provider =
                WebEngineProvider::new(engine, Client::new(), 5000, Duration::from_secs(60));
            assert!(provider.acquire(Some(Instant::now())).await.is_err());
            provider.acquire(None).await.unwrap();
            let short = if engine == Engine::Bing {
                end
            } else {
                Some(Instant::now() + Duration::from_millis(50))
            };
            let expected = if engine == Engine::Mwmbl {
                "paced: no Mwmbl slot before deadline"
            } else {
                PACED_SKIP_MSG
            };
            assert_eq!(provider.acquire(short).await.unwrap_err(), expected);
        }
    }

    #[test]
    fn cooldown_escalates_from_thirty_seconds_to_the_cap() {
        let max = Duration::from_secs(600);
        let steps: Vec<u64> = (1..=7).map(|n| cooldown_for(n, max).as_secs()).collect();
        assert_eq!(steps, [30, 60, 120, 240, 480, 600, 600]);
        assert_eq!(cooldown_for(1, Duration::from_secs(10)).as_secs(), 10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDG_OK: &str =
        include_str!("../../../tests/fixtures/web_engines/duckduckgo_alhambra.html");

    #[test]
    fn rate_limit_and_soft_blocks_are_flagged() {
        let e = interpret(Engine::DuckDuckGo, 429, "", "").unwrap_err();
        assert!(e.starts_with("rate_limited"), "{e}");
        assert!(
            interpret(Engine::DuckDuckGo, 202, "", "")
                .unwrap_err()
                .starts_with("blocked")
        );
        assert!(
            interpret(Engine::Bing, 403, "", "")
                .unwrap_err()
                .starts_with("blocked")
        );
        assert_eq!(
            interpret(Engine::Seznam, 500, "", "").unwrap_err(),
            "HTTP 500"
        );
    }

    #[test]
    fn captcha_page_with_no_results_is_blocked() {
        let page = r#"<html><body><form id="challenge-form"><div class="g-recaptcha"></div></form></body></html>"#;
        let e = interpret(Engine::Bing, 200, page, "").unwrap_err();
        assert!(e.starts_with("blocked: captcha"), "{e}");
    }

    #[test]
    fn empty_results_page_is_not_an_error() {
        let page = "<html><body><p>No results.</p></body></html>";
        assert!(
            interpret(Engine::RightDao, 200, page, "")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn real_results_page_mentioning_captcha_is_not_blocked() {
        // Captcha markers only count when no results were parsed.
        let mut page = DDG_OK.to_string();
        page.push_str("<p>g-recaptcha is a Google product</p>");
        assert!(
            !interpret(Engine::DuckDuckGo, 200, &page, "")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn real_fixtures_are_not_poisoned_and_a_mismatched_query_is() {
        let bing = include_str!("../../../tests/fixtures/web_engines/bing_rust_async_trait.html");
        assert!(interpret(Engine::Bing, 200, bing, "rust async trait").is_ok());
        assert!(interpret(Engine::DuckDuckGo, 200, DDG_OK, "Alhambra Granada").is_ok());
        let seznam = include_str!("../../../tests/fixtures/web_engines/seznam_alhambra.html");
        assert!(interpret(Engine::Seznam, 200, seznam, "Alhambra").is_ok());
        let e = interpret(Engine::Bing, 200, bing, "receta paella valenciana").unwrap_err();
        assert!(e.starts_with(POISONED_PREFIX), "{e}");
    }

    #[test]
    fn third_poisoned_page_in_a_row_enters_cooldown() {
        let p =
            WebEngineProvider::new(Engine::Bing, Client::new(), 1_000, Duration::from_secs(600));
        assert!(!p.poison_strike());
        assert!(!p.poison_strike());
        assert!(p.poison_strike());
        assert!(!p.poison_strike(), "streak resets after a cooldown");
    }

    #[test]
    fn cooldown_blocks_until_it_expires() {
        let client = Client::new();
        let p = WebEngineProvider::new(Engine::Bing, client, 1_000, Duration::from_secs(600));
        assert!(p.cooldown_left().is_none());
        p.enter_cooldown();
        let left = p.cooldown_left().expect("cooldown active");
        assert!((25..=30).contains(&left.as_secs()), "first block: 30 s");
        p.enter_cooldown();
        let left = p.cooldown_left().expect("cooldown active");
        assert!(
            (55..=60).contains(&left.as_secs()),
            "second block in a row: 60 s"
        );
    }

    #[test]
    fn publisher_retry_after_is_never_shortened_by_local_cooldown() {
        let provider =
            WebEngineProvider::new(Engine::Mwmbl, Client::new(), 1000, Duration::from_secs(30));
        provider.enter_cooldown_for(Some(Duration::from_secs(1800)));
        provider.enter_cooldown();
        assert!(provider.cooldown_left().unwrap() >= Duration::from_secs(1799));
    }

    #[test]
    fn base64url_roundtrip() {
        assert_eq!(base64url_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64url_decode("-_8").unwrap(), vec![0xfb, 0xff]);
    }

    #[test]
    fn accept_language_follows_query_lang() {
        assert_eq!(accept_language("es"), "es-ES,es;q=0.9,en;q=0.7");
        assert_eq!(accept_language("ja"), "ja-JP,ja;q=0.9,en;q=0.7");
        assert_eq!(accept_language("en"), "en-US,en;q=0.9");
    }
}
