use crate::cache::CacheStore;
use crate::extract::{extract_html, extract_plain_or_json};
use crate::robots::{RobotsCache, RobotsRules};
use crate::ssrf::SsrfGuard;
use chrono::Utc;
use futures::stream::{self, StreamExt};
use governor::{Quota, RateLimiter};
use krill_core::tokens::{estimate_tokens, truncate_to_tokens};
use krill_core::url_norm::{extract_domain, normalize_url};
use krill_core::{
    FetchFormat, FetchRequest, FetchResponse, FetchStatus, FetchedPage, KrillConfig, KrillError,
    MapRequest, MapResponse, Result, SourceTrust,
};
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::redirect::Policy;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tracing::{debug, warn};
use url::Url;

type DomainLimiter = RateLimiter<
    String,
    governor::state::keyed::DashMapStateStore<String>,
    governor::clock::DefaultClock,
>;

#[derive(Clone)]
pub struct Fetcher {
    cfg: Arc<KrillConfig>,
    ssrf: SsrfGuard,
    robots: RobotsCache,
    cache: CacheStore,
    limiter: Arc<DomainLimiter>,
    semaphore: Arc<Semaphore>,
}

impl Fetcher {
    pub fn new(cfg: Arc<KrillConfig>, cache: CacheStore) -> Result<Self> {
        let ssrf = SsrfGuard::new(cfg.fetch.allow_private_ips)?;
        let rps = NonZeroU32::new(cfg.fetch.per_domain_rps.max(1)).unwrap();
        let limiter = Arc::new(RateLimiter::dashmap(Quota::per_second(rps)));
        let semaphore = Arc::new(Semaphore::new(cfg.fetch.max_concurrency.max(1)));

        Ok(Self {
            cfg,
            ssrf,
            robots: RobotsCache::new(),
            cache,
            limiter,
            semaphore,
        })
    }

    pub fn cache(&self) -> &CacheStore {
        &self.cache
    }

    pub async fn fetch_many(&self, req: &FetchRequest) -> FetchResponse {
        let start = Instant::now();
        let concurrency = self.cfg.fetch.max_concurrency.max(1);
        let pages = stream::iter(req.urls.clone())
            .map(|url| async move {
                self.fetch_one(
                    &url,
                    req.format,
                    req.max_tokens,
                    req.extract_links,
                    req.force_refresh,
                )
                .await
            })
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>()
            .await;

        FetchResponse {
            pages,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        }
    }

    pub async fn fetch_one(
        &self,
        raw_url: &str,
        format: FetchFormat,
        max_tokens: Option<usize>,
        extract_links: bool,
        force_refresh: bool,
    ) -> FetchedPage {
        let start = Instant::now();
        let canonical = normalize_url(raw_url).unwrap_or_else(|| raw_url.to_string());
        let domain = extract_domain(&canonical);

        // 1. Check L1/L2 cache
        let cached_entry = self.cache.get_page(&canonical).await;
        let now = Utc::now().timestamp();
        if !force_refresh {
            if let Some(entry) = &cached_entry {
                if entry.expires_at > now && (!extract_links || !entry.page.links.is_empty()) {
                    metrics::counter!("krill_fetch_cache_hits_total").increment(1);
                    let mut page = entry.page.clone();
                    page.cached = true;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                    if let Some(limit) = max_tokens {
                        page.content = truncate_to_tokens(&page.content, limit);
                        page.token_count = estimate_tokens(&page.content);
                    }
                    return page;
                }
            }
        }
        metrics::counter!("krill_fetch_cache_misses_total").increment(1);

        let _permit = match self.semaphore.acquire().await {
            Ok(p) => p,
            Err(_) => {
                return error_page(
                    raw_url,
                    &domain,
                    FetchStatus::Error,
                    "concurrency semaphore closed",
                    start,
                );
            }
        };

        let parsed = match Url::parse(&canonical) {
            Ok(u) => u,
            Err(e) => {
                return error_page(
                    raw_url,
                    &domain,
                    FetchStatus::Error,
                    &format!("invalid url: {e}"),
                    start,
                );
            }
        };

        // 2. robots.txt check
        if self.cfg.fetch.respect_robots && !self.check_robots(&parsed).await {
            metrics::counter!("krill_fetch_robots_blocked_total").increment(1);
            return error_page(
                raw_url,
                &domain,
                FetchStatus::RobotsDisallowed,
                "disallowed by robots.txt",
                start,
            );
        }

        // 3. Per-domain politeness rate limit
        self.limiter.until_key_ready(&domain).await;

        let etag = cached_entry.as_ref().and_then(|c| c.etag.clone());
        let last_mod = cached_entry.as_ref().and_then(|c| c.last_modified.clone());

        // 4. Safe SSRF-checked fetch with manual redirect revalidation
        match self
            .safe_http_get(&parsed, etag.as_deref(), last_mod.as_deref(), None)
            .await
        {
            Ok(SafeHttpResponse::NotModified) => {
                if let Some(entry) = cached_entry {
                    let mut page = entry.page;
                    page.cached = true;
                    page.status = FetchStatus::NotModified;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                    self.cache
                        .put_page(
                            &canonical,
                            &page,
                            entry.etag,
                            entry.last_modified,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                    if let Some(limit) = max_tokens {
                        page.content = truncate_to_tokens(&page.content, limit);
                        page.token_count = estimate_tokens(&page.content);
                    }
                    return page;
                }
                error_page(
                    raw_url,
                    &domain,
                    FetchStatus::Error,
                    "304 Not Modified with empty cache",
                    start,
                )
            }
            Ok(SafeHttpResponse::Body {
                final_url,
                status_code,
                content_type,
                body,
                etag: new_etag,
                last_modified: new_last_mod,
            }) => {
                let final_domain = extract_domain(&final_url);
                if status_code == 403 || status_code == 429 {
                    metrics::counter!("krill_fetch_blocked_total", "domain" => final_domain.clone())
                        .increment(1);
                    return FetchedPage {
                        url: raw_url.to_string(),
                        final_url,
                        domain: final_domain,
                        status: FetchStatus::Blocked,
                        http_status: Some(status_code),
                        title: None,
                        author: None,
                        published_at: None,
                        language: None,
                        page_type: None,
                        extraction_quality: 0.0,
                        content: String::new(),
                        token_count: 0,
                        cached: false,
                        latency_ms: start.elapsed().as_millis() as u64,
                        links: Vec::new(),
                        error: Some(format!("HTTP {status_code}")),
                        source_trust: SourceTrust::UntrustedWeb,
                    };
                }

                if status_code >= 400 {
                    return error_page(
                        raw_url,
                        &final_domain,
                        FetchStatus::Error,
                        &format!("HTTP {status_code}"),
                        start,
                    );
                }

                let ct_lower = content_type.to_ascii_lowercase();
                let extracted = if ct_lower.contains("html") || ct_lower.contains("xhtml") || ct_lower.is_empty() {
                    extract_html(&body, &final_url, format, extract_links)
                } else if ct_lower.contains("text/")
                    || ct_lower.contains("json")
                    || ct_lower.contains("xml")
                {
                    extract_plain_or_json(&body, &ct_lower, &final_url)
                } else {
                    return error_page(
                        raw_url,
                        &final_domain,
                        FetchStatus::UnsupportedContentType,
                        &format!("unsupported content-type: {content_type}"),
                        start,
                    );
                };

                let mut page = FetchedPage {
                    url: raw_url.to_string(),
                    final_url,
                    domain: final_domain,
                    status: extracted.status,
                    http_status: Some(status_code),
                    title: extracted.title,
                    author: extracted.author,
                    published_at: extracted.published_at,
                    language: extracted.language,
                    page_type: extracted.page_type,
                    extraction_quality: extracted.extraction_quality,
                    content: extracted.content,
                    token_count: extracted.token_count,
                    cached: false,
                    latency_ms: start.elapsed().as_millis() as u64,
                    links: extracted.links,
                    error: None,
                    source_trust: SourceTrust::UntrustedWeb,
                };

                if page.status == FetchStatus::Ok {
                    self.cache
                        .put_page(
                            &canonical,
                            &page,
                            new_etag,
                            new_last_mod,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                }

                if let Some(limit) = max_tokens {
                    page.content = truncate_to_tokens(&page.content, limit);
                    page.token_count = estimate_tokens(&page.content);
                }

                metrics::histogram!("krill_fetch_latency_ms").record(page.latency_ms as f64);
                page
            }
            Err(err) => {
                let status = match &err {
                    KrillError::SsrfBlocked(_) => FetchStatus::SsrfBlocked,
                    KrillError::Timeout(_) => FetchStatus::Timeout,
                    KrillError::TooLarge { .. } => FetchStatus::TooLarge,
                    KrillError::RobotsDisallowed(_) => FetchStatus::RobotsDisallowed,
                    KrillError::UnsupportedContentType(_) => FetchStatus::UnsupportedContentType,
                    _ => FetchStatus::Error,
                };
                debug!("fetch failed for {raw_url}: {err}");
                error_page(raw_url, &domain, status, &err.to_string(), start)
            }
        }
    }

    pub async fn fetch_raw_text(&self, raw_url: &str) -> Result<Option<String>> {
        let parsed = Url::parse(raw_url).map_err(|e| KrillError::InvalidUrl(e.to_string()))?;
        match self.safe_http_get(&parsed, None, None, None).await? {
            SafeHttpResponse::Body {
                status_code, body, ..
            } if status_code < 400 => Ok(Some(body)),
            _ => Ok(None),
        }
    }

    /// Fetch up to `prefix_bytes` of a large text/XML resource (e.g. giant sitemap.xml)
    /// without failing when the full file exceeds `max_body_bytes`.
    pub async fn fetch_raw_text_prefix(
        &self,
        raw_url: &str,
        prefix_bytes: usize,
    ) -> Result<Option<String>> {
        let parsed = Url::parse(raw_url).map_err(|e| KrillError::InvalidUrl(e.to_string()))?;
        match self
            .safe_http_get(&parsed, None, None, Some(prefix_bytes))
            .await?
        {
            SafeHttpResponse::Body {
                status_code, body, ..
            } if status_code < 400 => Ok(Some(body)),
            _ => Ok(None),
        }
    }

    pub async fn map_domain(&self, req: &MapRequest) -> MapResponse {
        crate::map::map_domain(self, req).await
    }

    async fn check_robots(&self, url: &Url) -> bool {
        let origin = format!(
            "{}://{}{}",
            url.scheme(),
            url.host_str().unwrap_or_default(),
            url.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        let path_q = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };

        if let Some(rules) = self.robots.get(&origin).await {
            return rules.is_allowed(&path_q);
        }

        let robots_url = format!("{origin}/robots.txt");
        let rules = match self.fetch_raw_text(&robots_url).await {
            Ok(Some(body)) => RobotsRules::parse(&body, "krill"),
            _ => RobotsRules::default(),
        };
        let allowed = rules.is_allowed(&path_q);
        self.robots.insert(origin, rules).await;
        allowed
    }

    async fn safe_http_get(
        &self,
        initial_url: &Url,
        etag: Option<&str>,
        last_modified: Option<&str>,
        truncate_at_bytes: Option<usize>,
    ) -> Result<SafeHttpResponse> {
        let mut current = initial_url.clone();
        let timeout = Duration::from_millis(self.cfg.fetch.timeout_ms);
        let max_bytes = truncate_at_bytes.unwrap_or(self.cfg.fetch.max_body_bytes);

        for hop in 0..=self.cfg.fetch.max_redirects {
            let resolved = self.ssrf.validate_and_resolve(&current).await?;

            // Build per-hop client pinned to the validated IP (defeats DNS rebinding)
            let client = reqwest::Client::builder()
                .redirect(Policy::none())
                .timeout(timeout)
                .user_agent(&self.cfg.general.user_agent)
                .resolve(&resolved.host, resolved.pinned_addr)
                .build()
                .map_err(|e| KrillError::Http(e.to_string()))?;

            let mut req = client.get(current.as_str()).header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,text/markdown,text/plain;q=0.9,application/json;q=0.8,*/*;q=0.5",
            );
            if hop == 0 {
                if let Some(tag) = etag {
                    req = req.header(IF_NONE_MATCH, tag);
                }
                if let Some(lm) = last_modified {
                    req = req.header(IF_MODIFIED_SINCE, lm);
                }
            }

            let resp = req.send().await.map_err(|e| {
                if e.is_timeout() {
                    KrillError::Timeout(e.to_string())
                } else {
                    KrillError::Http(e.to_string())
                }
            })?;

            let status = resp.status();
            if status.as_u16() == 304 {
                return Ok(SafeHttpResponse::NotModified);
            }

            if status.is_redirection() {
                if hop == self.cfg.fetch.max_redirects {
                    return Err(KrillError::Http("too many redirects".to_string()));
                }
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| KrillError::Http("redirect missing Location".to_string()))?;
                current = current
                    .join(loc)
                    .map_err(|e| KrillError::InvalidUrl(e.to_string()))?;
                continue;
            }

            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let resp_etag = resp
                .headers()
                .get(ETAG)
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            let resp_lm = resp
                .headers()
                .get(LAST_MODIFIED)
                .and_then(|v| v.to_str().ok())
                .map(String::from);

            if truncate_at_bytes.is_none() {
                if let Some(len) = resp.content_length() {
                    if len as usize > max_bytes {
                        return Err(KrillError::TooLarge { max_bytes });
                    }
                }
            }

            let mut stream = resp.bytes_stream();
            let mut buf = Vec::with_capacity(32 * 1024);
            while let Some(chunk) = stream.next().await {
                let bytes = chunk.map_err(|e| KrillError::Http(e.to_string()))?;
                if buf.len() + bytes.len() > max_bytes {
                    if truncate_at_bytes.is_some() {
                        let remain = max_bytes.saturating_sub(buf.len());
                        buf.extend_from_slice(&bytes[..remain]);
                        break;
                    }
                    warn!("response exceeded max_body_bytes for {}", current);
                    return Err(KrillError::TooLarge { max_bytes });
                }
                buf.extend_from_slice(&bytes);
            }

            let body = String::from_utf8_lossy(&buf).into_owned();
            return Ok(SafeHttpResponse::Body {
                final_url: current.to_string(),
                status_code: status.as_u16(),
                content_type,
                body,
                etag: resp_etag,
                last_modified: resp_lm,
            });
        }

        Err(KrillError::Http("redirect loop".to_string()))
    }
}

enum SafeHttpResponse {
    NotModified,
    Body {
        final_url: String,
        status_code: u16,
        content_type: String,
        body: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

fn error_page(
    raw_url: &str,
    domain: &str,
    status: FetchStatus,
    msg: &str,
    start: Instant,
) -> FetchedPage {
    FetchedPage {
        url: raw_url.to_string(),
        final_url: raw_url.to_string(),
        domain: domain.to_string(),
        status,
        http_status: None,
        title: None,
        author: None,
        published_at: None,
        language: None,
        page_type: None,
        extraction_quality: 0.0,
        content: String::new(),
        token_count: 0,
        cached: false,
        latency_ms: start.elapsed().as_millis() as u64,
        links: Vec::new(),
        error: Some(msg.to_string()),
        source_trust: SourceTrust::UntrustedWeb,
    }
}
