#[path = "adaptive.rs"]
mod adaptive;
#[path = "lane.rs"]
mod lane;

use crate::cache::{CacheStore, CachedPageEntry};
use crate::extract::{
    extract_html_full, extract_jsonld_by_schema, extract_links_from_html, extract_pdf_bytes,
    extract_plain_or_json, is_pdf, page_versions, pdf_start, rank_outgoing_links,
    rank_place_subpage_links,
};
use crate::html::{self, Job, Readers, Work};
use crate::pdf;
use crate::robots::{RobotsCache, RobotsRules};
use crate::ssrf::SsrfGuard;
use adaptive::Pacer;
pub use adaptive::retry_after_duration;
use chrono::Utc;
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};
use futures::FutureExt;
use futures::stream::{self, StreamExt};
use governor::{Quota, RateLimiter};
use lane::Lane;
pub use lane::site_key;
use pirgano_core::tokens::{detect_language, estimate_tokens, page_language};
use pirgano_core::url_norm::{domain_matches_filter, extract_domain, normalize_url};
use pirgano_core::{
    FetchFormat, FetchRequest, FetchResponse, FetchStatus, FetchedPage, MapRequest, MapResponse,
    PageImage, PirganoConfig, PirganoError, Result, SourceTrust,
};
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashSet;
use std::num::NonZeroU32;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::{debug, warn};
use url::Url;

/// Explicit opt-in caps a scrape at three total attempts.
const MAX_SCRAPE_RETRIES: u8 = 2;
/// Error prefixes, since `PirganoError::Http` carries only a message.
const TRANSPORT_ERROR: &str = "transport: ";
const COOLDOWN_ERROR: &str = "host cooldown";
/// The site answered 429 earlier in this batch.
pub const SITE_STOPPED: &str = "site stopped after HTTP 429";

/// Redirects a document read may follow. Every hop repeats all checks.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Follow {
    None,
    Origin,
    /// The same host with or without `www.`, never from HTTPS to HTTP.
    Site,
}

impl Follow {
    fn allows(self, from: &Url, to: &Url) -> bool {
        let host = |url: &Url| {
            url.host_str()
                .map(|h| h.trim_start_matches("www.").to_owned())
        };
        crate::document::valid_http_url(to)
            && match self {
                Self::None => false,
                Self::Origin => from.origin() == to.origin(),
                Self::Site => {
                    host(from) == host(to) && !(from.scheme() == "https" && to.scheme() == "http")
                }
            }
    }
}

/// How one request is paced and checked.
#[derive(Clone, Copy, PartialEq)]
enum Gate {
    /// robots.txt, sitemaps and other discovery files: not paced.
    Internal,
    /// Page and API requests: quota and slowdown on every hop.
    Fetch,
    /// Explicit caller opt-out, including any redirects.
    Explicit,
    /// Like `Fetch`, plus same-origin redirects and robots.txt on every hop.
    Scrape,
    /// User-facing document observation. Redirects stop unless allowed here.
    Document(Follow),
    /// Cap discovery indexes independently of general document reads.
    DocumentIndex,
    /// Strict robots lookup: no redirects and no reuse of permissive robots rules.
    DocumentRobots,
}

type DomainLimiter = RateLimiter<
    String,
    governor::state::keyed::DashMapStateStore<String>,
    governor::clock::DefaultClock,
>;

#[derive(Clone)]
pub struct Fetcher {
    pub(crate) cfg: Arc<PirganoConfig>,
    ssrf: SsrfGuard,
    pub(crate) document_ssrf: SsrfGuard,
    pub(crate) documents: moka::future::Cache<String, (Instant, pirgano_core::DocumentPage)>,
    robots: RobotsCache,
    pub(crate) document_robots: RobotsCache,
    clients: moka::future::Cache<(String, std::net::SocketAddr), reqwest::Client>,
    cache: CacheStore,
    limiter: Arc<DomainLimiter>,
    pacer: Pacer,
    renderer: Arc<OnceLock<reqwest::Client>>,
    pub(crate) semaphore: Arc<Semaphore>,
    pub(crate) readers: Arc<Readers>,
    scope: Option<Arc<DomainScope>>,
    lane: Option<Arc<Lane>>,
}

struct DomainScope {
    allow: Vec<String>,
    deny: Vec<String>,
    origin: Option<url::Origin>,
    parent: Option<Arc<DomainScope>>,
}

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub format: FetchFormat,
    pub max_tokens: Option<usize>,
    pub selector: Option<String>,
    pub extract_links: bool,
    pub extract_images: bool,
    pub follow_place_links: bool,
    pub follow_links: usize,
    pub follow_external_links: bool,
    pub focus_query: Option<String>,
    pub js_fallback: bool,
    pub force_refresh: bool,
    pub ignore_robots: bool,
    pub extract_schema: Vec<String>,
    /// The language that the page declares and its versions in others.
    pub versions: bool,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            format: FetchFormat::default(),
            max_tokens: None,
            selector: None,
            extract_links: false,
            extract_images: true,
            follow_place_links: false,
            follow_links: 0,
            follow_external_links: false,
            focus_query: None,
            js_fallback: true,
            force_refresh: false,
            ignore_robots: false,
            extract_schema: Vec::new(),
            versions: false,
        }
    }
}

/// A conditional document request returns None only for a validated HTTP 304.
pub struct ScrapeBody {
    pub url: Url,
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Fetcher {
    pub fn new(cfg: Arc<PirganoConfig>, cache: CacheStore) -> Result<Self> {
        let ssrf = SsrfGuard::new(cfg.fetch.allow_private_ips)?;
        let rps = NonZeroU32::new(cfg.fetch.per_domain_rps.max(1)).unwrap();
        let quota = Quota::per_second(rps).allow_burst(cfg.fetch.per_domain_burst.unwrap_or(rps));
        let limiter = Arc::new(RateLimiter::dashmap(quota));
        let semaphore = Arc::new(Semaphore::new(cfg.fetch.max_concurrency.max(1)));

        Ok(Self {
            cfg,
            ssrf,
            document_ssrf: SsrfGuard::new(false)?,
            documents: moka::future::Cache::builder()
                .max_capacity(64)
                .time_to_live(Duration::from_secs(120))
                .build(),
            robots: RobotsCache::new(),
            document_robots: RobotsCache::new(),
            clients: moka::future::Cache::builder()
                .max_capacity(64)
                .time_to_idle(Duration::from_secs(60))
                .build(),
            cache,
            limiter,
            pacer: Pacer::new(Duration::from_secs(1) / rps.get()),
            renderer: Arc::default(),
            semaphore,
            readers: html::global(),
            scope: None,
            lane: None,
        })
    }

    /// For long batches: at most `limit` requests in flight, one at a time per site, and no more
    /// requests to a site that answers 429.
    pub fn one_request_per_site(mut self, limit: usize) -> Self {
        self.lane = Some(Arc::new(Lane::new(limit)));
        self
    }

    /// Apply a per-request policy without creating another client, quota or cache.
    /// A restricted request cannot ask an external renderer to visit arbitrary hosts.
    pub fn with_domain_filter(&self, allow: &[String], deny: &[String]) -> Self {
        let mut fetcher = self.clone();
        if !allow.is_empty() || !deny.is_empty() {
            fetcher.scope = Some(Arc::new(DomainScope {
                allow: allow.to_vec(),
                deny: deny.to_vec(),
                origin: None,
                parent: self.scope.clone(),
            }));
        }
        fetcher
    }

    pub(crate) fn for_origin(&self, site: &Url) -> Self {
        let mut restricted = self.clone();
        restricted.scope = Some(Arc::new(DomainScope {
            allow: vec![],
            deny: vec![],
            origin: Some(site.origin()),
            parent: self.scope.clone(),
        }));
        restricted
    }

    pub(crate) fn allows(&self, url: &Url) -> bool {
        let mut scope = self.scope.as_deref();
        while let Some(s) = scope {
            if s.origin
                .as_ref()
                .is_some_and(|origin| *origin != url.origin())
                || !url
                    .host_str()
                    .is_some_and(|host| domain_matches_filter(host, &s.allow, &s.deny))
            {
                return false;
            }
            scope = s.parent.as_deref();
        }
        true
    }

    pub fn allows_url(&self, raw_url: &str) -> bool {
        self.scope.is_none() || Url::parse(raw_url).is_ok_and(|url| self.allows(&url))
    }

    pub fn cache(&self) -> &CacheStore {
        &self.cache
    }

    pub async fn fetch_many(&self, req: &FetchRequest) -> FetchResponse {
        let start = Instant::now();
        let concurrency = self.cfg.fetch.max_concurrency.max(1);
        let opts = FetchOptions {
            format: req.format,
            max_tokens: req.max_tokens,
            selector: req.selector.clone(),
            extract_links: req.extract_links,
            extract_images: req.extract_images,
            follow_place_links: req.follow_place_links,
            follow_links: req.follow_links.min(5),
            follow_external_links: req.follow_external_links,
            focus_query: req.query.clone(),
            js_fallback: req.js_fallback,
            force_refresh: req.force_refresh,
            ignore_robots: req.ignore_robots,
            extract_schema: req.extract_schema.clone(),
            versions: false,
        };
        let pages = stream::iter(req.urls.clone())
            .map(|url| {
                let opts = opts.clone();
                async move {
                    let read = self.fetch_one_with_options(&url, &opts);
                    // Whatever breaks here, the other pages of the batch are still worth having.
                    AssertUnwindSafe(read)
                        .catch_unwind()
                        .await
                        .unwrap_or_else(|_| {
                            let domain = extract_domain(&url);
                            let reason = "internal error while reading this page";
                            error_page(&url, &domain, FetchStatus::Error, reason, start)
                        })
                }
            })
            .buffered(concurrency)
            .collect::<Vec<_>>()
            .await;

        FetchResponse {
            pages,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        }
    }

    /// Extract a downloaded body away from the async threads. HTML and PDFs are read in other
    /// processes, that stop when the caller goes away. For anything else the permit travels with
    /// the work, to keep counting towards `max_concurrency` until it ends. PDFs have their own
    /// limits, so they give the permit back. The last value tells why a page was not read.
    async fn extract_body(
        &self,
        permit: OwnedSemaphorePermit,
        body: Vec<u8>,
        content_type: &str,
        final_url: &str,
        opts: &FetchOptions,
    ) -> (PageRead, OwnedSemaphorePermit, Option<String>) {
        let url = final_url.to_owned();
        if is_pdf(&body, content_type, final_url) {
            let read = pdf::blocking(Some(permit), move || extract_pdf_bytes(&body, &url));
            let (doc, error) = match read.await {
                Ok(doc) => (doc, None),
                Err(failure) => (extract_pdf_bytes(&[], final_url), Some(failure.to_string())),
            };
            let permit = self.semaphore.clone().acquire_owned().await;
            return (doc.into(), permit.expect("never closed"), error);
        }
        if is_html(content_type) {
            let job = PageJob::new(content_type, final_url, opts);
            let (read, permit) = self.readers.read(job, body, permit).await;
            return match read {
                Ok(read) => (read, permit, None),
                Err(failure) => {
                    let page = empty_document(FetchStatus::Error).into();
                    (page, permit, Some(failure.to_string()))
                }
            };
        }
        let (content_type, opts) = (content_type.to_owned(), opts.clone());
        tokio::task::spawn_blocking(move || {
            let doc = contained(&url, || {
                extract_bytes(
                    &body,
                    &content_type,
                    &url,
                    opts.format,
                    opts.extract_links,
                    opts.extract_images,
                    opts.selector.as_deref(),
                )
            })
            .unwrap_or_else(|| empty_document(FetchStatus::Error));
            (doc.into(), permit, None)
        })
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }

    pub async fn fetch_one(
        &self,
        raw_url: &str,
        format: FetchFormat,
        max_tokens: Option<usize>,
        extract_links: bool,
        force_refresh: bool,
    ) -> FetchedPage {
        let opts = FetchOptions {
            format,
            max_tokens,
            selector: None,
            extract_links,
            extract_images: true,
            follow_place_links: false,
            follow_links: 0,
            follow_external_links: false,
            focus_query: None,
            js_fallback: true,
            force_refresh,
            ignore_robots: false,
            extract_schema: Vec::new(),
            versions: false,
        };
        self.fetch_one_with_options(raw_url, &opts).await
    }

    pub fn fetch_one_with_options<'a>(
        &'a self,
        raw_url: &'a str,
        opts: &'a FetchOptions,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = FetchedPage> + Send + 'a>> {
        Box::pin(self.fetch_one_with_options_inner(raw_url, opts))
    }

    async fn fetch_one_with_options_inner(
        &self,
        raw_url: &str,
        opts: &FetchOptions,
    ) -> FetchedPage {
        let start = Instant::now();
        let canonical = normalize_url(raw_url).unwrap_or_else(|| raw_url.to_string());
        let domain = extract_domain(&canonical);
        if !self.allows_url(&canonical) {
            return error_page(
                raw_url,
                &domain,
                FetchStatus::Blocked,
                &PirganoError::DomainBlocked.to_string(),
                start,
            );
        }
        let has_selector = opts
            .selector
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_schema = !opts.extract_schema.is_empty();
        let has_follow_links = opts.follow_links > 0;

        // An explicitly exempt read must never seed a later automated request.
        // Old cache keys have no policy or representation identity.
        let cacheable = self.cfg.fetch.respect_robots
            && !opts.ignore_robots
            && !has_selector
            && !opts.follow_place_links
            && !has_schema
            && !has_follow_links;
        let cache_key = format!(
            "page:v2:{:?}:{}:{}:{}:{:?}:{}",
            opts.format,
            opts.extract_images,
            self.cfg.fetch.allow_private_ips,
            opts.js_fallback && self.scope.is_none(),
            self.cfg.general.user_agent,
            canonical
        );
        let cached_entry = if !cacheable {
            None
        } else {
            // Validate cached redirect targets too, including stale entries
            // that could be reused on a successful 304 revalidation.
            self.cache.get_page(&cache_key).await.filter(|entry| {
                self.allows_url(&entry.page.final_url)
                    && (self.scope.is_none() || entry.page.subpages_fetched.is_empty())
            })
        };
        let now = Utc::now().timestamp();
        if !opts.force_refresh {
            if let Some(entry) = &cached_entry {
                if entry.expires_at > now && (!opts.extract_links || links_are_known(entry)) {
                    metrics::counter!("pirgano_fetch_cache_hits_total").increment(1);
                    let mut page = entry.page.clone();
                    page.cached = true;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                    if let Some(limit) = opts.max_tokens {
                        page.trim_to_tokens(limit);
                    }
                    return page;
                }
            }
        }
        metrics::counter!("pirgano_fetch_cache_misses_total").increment(1);

        // Do not hold a global permit while this host cools down.
        self.pacer.cooled(&domain).await;
        let mut permit = match self.semaphore.clone().acquire_owned().await {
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

        // 2a. Wikipedia clean Action API shortcut (avoids heavy HTML tables/infoboxes/citations)
        if !has_selector {
            if let Some(mut wiki_page) = self
                .try_fetch_wikipedia_api(&parsed, raw_url, opts, start)
                .await
            {
                // Release concurrency permit before any 1-hop hyperlink fetches
                drop(permit);

                // Follow high-signal external links / sibling language articles when requested
                // OR automatically when `follow_place_links` encounters a short Wikipedia stub!
                let auto_stub_follow = opts.follow_place_links
                    && wiki_page.content.len() < 450
                    && !wiki_page.links.is_empty();
                let effective_follow = if opts.follow_links > 0 {
                    opts.follow_links.min(5)
                } else if auto_stub_follow {
                    2
                } else {
                    0
                };
                if effective_follow > 0 {
                    let final_u = wiki_page.final_url.clone();
                    self.enrich_with_followed_links(
                        &mut wiki_page,
                        &[],
                        &final_u,
                        opts,
                        effective_follow,
                        true,
                    )
                    .await;
                    wiki_page.latency_ms = start.elapsed().as_millis() as u64;
                } else if cacheable {
                    self.cache
                        .put_page(
                            &cache_key,
                            &wiki_page,
                            None,
                            None,
                            opts.extract_links,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                }
                if let Some(limit) = opts.max_tokens {
                    wiki_page.trim_to_tokens(limit);
                }
                return wiki_page;
            }
        }

        // 2a-bis. Official Bluesky Public API thread shortcut (`public.api.bsky.app`, keyless):
        // resolves `bsky.app/profile/<handle>/post/<rkey>` into the full parent + post + replies
        // thread + all embedded/facet links (avoids empty `bsky.app` JS SPA shells!).
        if !has_selector {
            if let Some(mut bsky_page) = self
                .try_fetch_bluesky_thread(&parsed, raw_url, opts, start)
                .await
            {
                drop(permit);
                if opts.follow_links > 0 {
                    let final_u = bsky_page.final_url.clone();
                    self.enrich_with_followed_links(
                        &mut bsky_page,
                        &[],
                        &final_u,
                        opts,
                        opts.follow_links.min(5),
                        true,
                    )
                    .await;
                    bsky_page.latency_ms = start.elapsed().as_millis() as u64;
                } else if cacheable {
                    self.cache
                        .put_page(
                            &cache_key,
                            &bsky_page,
                            None,
                            None,
                            opts.extract_links,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                }
                if let Some(limit) = opts.max_tokens {
                    bsky_page.trim_to_tokens(limit);
                }
                return bsky_page;
            }
        }

        // 2b. Clean site-aware shortcuts (arXiv HTML5, GitHub repo README.md)
        if !has_selector {
            if let Some(shortcut_url) = suggest_clean_shortcut(&parsed) {
                if let Ok(sc_parsed) = Url::parse(&shortcut_url) {
                    if let Ok(SafeHttpResponse::Body {
                        final_url,
                        status_code,
                        content_type,
                        body_bytes,
                        etag: new_etag,
                        last_modified: new_last_mod,
                    }) = self.paced_http_get(&sc_parsed, None, None).await
                    {
                        if status_code < 400 && !body_bytes.is_empty() {
                            let read;
                            (read, permit, _) = self
                                .extract_body(permit, body_bytes, &content_type, &final_url, opts)
                                .await;
                            let extracted = read.doc;
                            if extracted.status == FetchStatus::Ok && extracted.content.len() >= 120
                            {
                                let mut page = FetchedPage {
                                    url: raw_url.to_string(),
                                    final_url,
                                    domain: domain.clone(),
                                    status: FetchStatus::Ok,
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
                                    images: extracted.images,
                                    opening_hours_hints: extracted.opening_hours_hints,
                                    subpages_fetched: Vec::new(),
                                    content_sources: Vec::new(),
                                    focus_matched: None,
                                    render_engine: Some("http".to_string()),
                                    structured_data: Vec::new(),
                                    versions: Vec::new(),
                                    error: None,
                                    source_trust: SourceTrust::UntrustedWeb,
                                };
                                if cacheable {
                                    self.cache
                                        .put_page(
                                            &cache_key,
                                            &page,
                                            new_etag,
                                            new_last_mod,
                                            opts.extract_links,
                                            self.cfg.fetch.cache_ttl_secs,
                                        )
                                        .await;
                                }
                                if let Some(limit) = opts.max_tokens {
                                    page.trim_to_tokens(limit);
                                }
                                return page;
                            }
                        }
                    }
                }
            }
        }

        // 3. robots.txt check (always on for automated crawls; opt-out only for explicit user URLs)
        if self.cfg.fetch.respect_robots && !opts.ignore_robots {
            match self.check_robots(&parsed).await {
                Ok(true) => {}
                Ok(false) => {
                    metrics::counter!("pirgano_fetch_robots_blocked_total").increment(1);
                    return error_page(
                        raw_url,
                        &domain,
                        FetchStatus::RobotsDisallowed,
                        "disallowed by robots.txt",
                        start,
                    );
                }
                Err(err) => {
                    return error_page(
                        raw_url,
                        &domain,
                        fetch_failure_status(&err),
                        &format!("could not verify robots.txt: {err}"),
                        start,
                    );
                }
            }
        }

        // A 304 would bring back the same copy, still without the links this request needs.
        let cached_entry =
            cached_entry.filter(|entry| !opts.extract_links || links_are_known(entry));
        let etag = cached_entry.as_ref().and_then(|c| c.etag.clone());
        let last_mod = cached_entry.as_ref().and_then(|c| c.last_modified.clone());

        // 4. Safe SSRF-checked fetch with manual redirect revalidation, paced on every hop
        let gate = if opts.ignore_robots {
            Gate::Explicit
        } else {
            Gate::Fetch
        };
        match self
            .http_get_inner(&parsed, etag.as_deref(), last_mod.as_deref(), None, gate)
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
                            &cache_key,
                            &page,
                            entry.etag,
                            entry.last_modified,
                            entry.links_extracted,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                    if let Some(limit) = opts.max_tokens {
                        page.trim_to_tokens(limit);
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
                body_bytes,
                etag: new_etag,
                last_modified: new_last_mod,
            }) => {
                let final_domain = extract_domain(&final_url);
                if status_code == 403 || status_code == 429 {
                    metrics::counter!("pirgano_fetch_blocked_total", "domain" => final_domain.clone())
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
                        images: Vec::new(),
                        opening_hours_hints: Vec::new(),
                        subpages_fetched: Vec::new(),
                        content_sources: Vec::new(),
                        focus_matched: None,
                        render_engine: Some("http".to_string()),
                        structured_data: Vec::new(),
                        versions: Vec::new(),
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

                let (mut read, mut permit, error) = self
                    .extract_body(permit, body_bytes, &content_type, &final_url, opts)
                    .await;

                if read.doc.status == FetchStatus::UnsupportedContentType {
                    return error_page(
                        raw_url,
                        &final_domain,
                        FetchStatus::UnsupportedContentType,
                        &format!("unsupported content-type: {content_type}"),
                        start,
                    );
                }

                let mut render_engine = "http".to_string();
                // 6. Optional HTTP -> Playwright waterfall fallback ONLY on empty JS/SPA shells
                if is_html(&content_type)
                    && opts.js_fallback
                    && self.scope.is_none()
                    && (read.doc.status == FetchStatus::JsRequired && status_code == 200)
                {
                    if let Some(pw_html) = self.try_playwright_render(&final_url).await {
                        let job = PageJob::new(RENDERED_HTML, &final_url, opts);
                        let rendered = self.readers.read(job, pw_html.into_bytes(), permit);
                        let (rendered, returned) = rendered.await;
                        permit = returned;
                        if let Ok(rendered) = rendered
                            && rendered.doc.content.len() > read.doc.content.len()
                        {
                            read = rendered;
                            render_engine = "playwright".to_string();
                        }
                    }
                }

                let extracted = read.doc;
                let mut page = FetchedPage {
                    url: raw_url.to_string(),
                    final_url: final_url.clone(),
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
                    images: extracted.images,
                    opening_hours_hints: extracted.opening_hours_hints,
                    subpages_fetched: Vec::new(),
                    content_sources: Vec::new(),
                    focus_matched: None,
                    render_engine: Some(render_engine),
                    structured_data: read.structured_data,
                    versions: read.versions,
                    error,
                    source_trust: SourceTrust::UntrustedWeb,
                };

                // 6b. Clean redirect-URL metadata parser for map short-links (e.g. `maps.app.goo.gl`
                //     -> `/maps/place/<Name,+Address>/@lat,lon`): extracts full name, address &
                //     coordinates strictly from `final_url` without scraping map HTML.
                if page.content.len() < 200
                    || page
                        .title
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("Google Maps"))
                {
                    enrich_from_map_redirect_url(&mut page);
                }

                // Release concurrency permit before 1-hop subpage fetches so subpages never deadlock
                drop(permit);

                // 7. 1-hop place subpage crawl (hours/visit/access/about/contact)
                if opts.follow_place_links && page.status == FetchStatus::Ok {
                    self.enrich_with_place_subpages(&mut page, read.place_links, opts)
                        .await;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                }

                // 7b. General 1-hop query-guided hyperlink navigation (`follow_links > 0`)
                if opts.follow_links > 0 && page.status == FetchStatus::Ok {
                    let is_wiki_or_commons = page.domain.ends_with("wikipedia.org")
                        || page.domain.ends_with("wikimedia.org")
                        || page.domain.ends_with("wikivoyage.org");
                    let allow_ext = opts.follow_external_links || is_wiki_or_commons;
                    self.enrich_with_followed_links(
                        &mut page,
                        &read.links,
                        &final_url,
                        opts,
                        opts.follow_links.min(5),
                        allow_ext,
                    )
                    .await;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                }

                if page.status == FetchStatus::Ok && cacheable {
                    self.cache
                        .put_page(
                            &cache_key,
                            &page,
                            new_etag,
                            new_last_mod,
                            opts.extract_links,
                            self.cfg.fetch.cache_ttl_secs,
                        )
                        .await;
                }

                if let Some(limit) = opts.max_tokens {
                    page.trim_to_tokens(limit);
                }

                metrics::histogram!("pirgano_fetch_latency_ms").record(page.latency_ms as f64);
                page
            }
            Err(err) => {
                let status = fetch_failure_status(&err);
                debug!("fetch failed for {raw_url}: {err}");
                error_page(raw_url, &domain, status, &err.to_string(), start)
            }
        }
    }

    /// Fetch a publisher's documentation index once, including robots, pacing
    /// and same-origin redirect checks. Resolve links against the final URL.
    pub async fn documentation_index(&self, url: &Url) -> Result<(Url, String)> {
        self.index_text(url, None).await
    }

    pub(crate) async fn index_text(
        &self,
        url: &Url,
        prefix: Option<usize>,
    ) -> Result<(Url, String)> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| PirganoError::Http("fetch queue closed".into()))?;
        match self
            .http_get_inner(url, None, None, prefix, Gate::Scrape)
            .await?
        {
            SafeHttpResponse::Body {
                final_url,
                status_code: 200,
                content_type,
                body_bytes,
                ..
            } => {
                let base = Url::parse(&final_url)
                    .map_err(|err| PirganoError::InvalidUrl(err.to_string()))?;
                let text = String::from_utf8(text_to_utf8(body_bytes, &content_type, &final_url))
                    .map_err(|_| PirganoError::Http("invalid documentation index".into()))?;
                Ok((base, text))
            }
            SafeHttpResponse::Body { status_code, .. } => {
                Err(PirganoError::Http(format!("HTTP {status_code}")))
            }
            SafeHttpResponse::NotModified => Err(PirganoError::Http("unexpected 304".into())),
        }
    }

    pub async fn fetch_raw_text(&self, raw_url: &str) -> Result<Option<String>> {
        let parsed = Url::parse(raw_url).map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
        match self.safe_http_get(&parsed, None, None, None).await? {
            SafeHttpResponse::Body {
                status_code,
                body_bytes,
                ..
            } if status_code < 400 => Ok(Some(String::from_utf8_lossy(&body_bytes).into_owned())),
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
        let parsed = Url::parse(raw_url).map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
        match self
            .safe_http_get(&parsed, None, None, Some(prefix_bytes))
            .await?
        {
            SafeHttpResponse::Body {
                status_code,
                body_bytes,
                ..
            } if status_code < 400 => Ok(Some(String::from_utf8_lossy(&body_bytes).into_owned())),
            _ => Ok(None),
        }
    }

    pub async fn map_domain(&self, req: &MapRequest) -> MapResponse {
        crate::map::map_domain(self, req).await
    }

    /// Clean Wikipedia Action API shortcut: fetches plain structured article text + original hero
    /// image via `/w/api.php?action=query&prop=extracts|pageimages|info` instead of scraping heavy
    /// Wikipedia HTML tables/infoboxes. Returns `None` if the URL isn't a Wikipedia article or API fails.
    async fn try_fetch_wikipedia_api(
        &self,
        url: &Url,
        raw_url: &str,
        opts: &FetchOptions,
        start: Instant,
    ) -> Option<FetchedPage> {
        let (lang, encoded_title) = parse_wikipedia_article_url(url)?;
        let api_url = format!(
            "https://{lang}.wikipedia.org/w/api.php?action=query&prop=extracts|pageimages|info|extlinks|langlinks&explaintext=1&exsectionformat=plain&piprop=original&inprop=url&ellimit=20&lllimit=15&llprop=url&redirects=1&format=json&titles={encoded_title}"
        );
        let parsed_api = Url::parse(&api_url).ok()?;
        let domain = extract_domain(url.as_str());

        let SafeHttpResponse::Body {
            status_code,
            body_bytes,
            ..
        } = self.paced_http_get(&parsed_api, None, None).await.ok()?
        else {
            return None;
        };
        if status_code >= 400 || body_bytes.is_empty() {
            return None;
        }
        let val: serde_json::Value = serde_json::from_slice(&body_bytes).ok()?;
        let pages = val.get("query")?.get("pages")?.as_object()?;
        let page_obj = pages.values().next()?;
        if page_obj.get("missing").is_some() {
            return None;
        }
        let extract = page_obj.get("extract")?.as_str()?.trim();
        if extract.len() < 80 {
            return None;
        }
        let title = page_obj
            .get("title")
            .and_then(|v| v.as_str())
            .map(String::from);
        let full_url = page_obj
            .get("fullurl")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| url.to_string());
        if !self.allows_url(&full_url) {
            return None;
        }

        let mut images = Vec::new();
        if opts.extract_images {
            if let Some(orig) = page_obj.get("original") {
                if let Some(src) = orig.get("source").and_then(|v| v.as_str()) {
                    images.push(PageImage {
                        url: src.to_string(),
                        alt: title.clone(),
                        source: "wikipedia".to_string(),
                        width: orig.get("width").and_then(|v| v.as_u64()).map(|n| n as u32),
                        height: orig
                            .get("height")
                            .and_then(|v| v.as_u64())
                            .map(|n| n as u32),
                    });
                }
            }
        }

        let mut wiki_links: Vec<pirgano_core::ExtractedLink> = Vec::new();
        // Extract curated sibling Wikipedia language articles (e.g. rich de.wikipedia from it.wikipedia stub)
        if let Some(ll_arr) = page_obj.get("langlinks").and_then(|v| v.as_array()) {
            const MAJOR_LANGS: &[&str] = &["en", "de", "es", "it", "pt", "fr", "ca", "gl", "ja"];
            for item in ll_arr {
                let lcode = item.get("lang").and_then(|v| v.as_str()).unwrap_or("");
                if !MAJOR_LANGS.contains(&lcode) {
                    continue;
                }
                if let Some(u) = item.get("url").and_then(|v| v.as_str()) {
                    let ltitle = item.get("*").and_then(|v| v.as_str()).unwrap_or("");
                    wiki_links.push(pirgano_core::ExtractedLink {
                        url: u.to_string(),
                        text: format!("wikipedia:{lcode} {ltitle}").trim().to_string(),
                        internal: false,
                    });
                }
            }
        }
        // Extract curated External Links section (official websites, heritage registers, press)
        if let Some(ext_arr) = page_obj.get("extlinks").and_then(|v| v.as_array()) {
            for item in ext_arr {
                if let Some(u) = item
                    .get("*")
                    .or_else(|| item.get("url"))
                    .and_then(|v| v.as_str())
                {
                    let trimmed = u.trim();
                    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                        wiki_links.push(pirgano_core::ExtractedLink {
                            url: trimmed.to_string(),
                            text: "external_link".to_string(),
                            internal: false,
                        });
                    }
                }
            }
        }

        let content = extract.to_string();
        let token_count = estimate_tokens(&content);
        let detected = detect_language(&content);

        Some(FetchedPage {
            url: raw_url.to_string(),
            final_url: full_url,
            domain,
            status: FetchStatus::Ok,
            http_status: Some(status_code),
            title,
            author: None,
            published_at: None,
            language: Some(if lang.len() == 2 { lang } else { detected }),
            page_type: Some("wikipedia".to_string()),
            extraction_quality: 0.98,
            content,
            token_count,
            cached: false,
            latency_ms: start.elapsed().as_millis() as u64,
            links: wiki_links,
            images,
            opening_hours_hints: Vec::new(),
            subpages_fetched: Vec::new(),
            content_sources: Vec::new(),
            focus_matched: None,
            render_engine: Some("wikipedia_api".to_string()),
            structured_data: Vec::new(),
            versions: Vec::new(),
            error: None,
            source_trust: SourceTrust::UntrustedWeb,
        })
    }

    /// Official Bluesky Public API shortcut (`public.api.bsky.app/xrpc/app.bsky.feed.getPostThread`,
    /// keyless, 0 EUR): turns any `bsky.app/profile/<handle>/post/<rkey>` URL into clean Markdown
    /// containing parent context, the main post, top replies, embedded images, and all outgoing
    /// links (`embed.external` + `record.facets`) ready for `follow_links`.
    async fn try_fetch_bluesky_thread(
        &self,
        url: &Url,
        raw_url: &str,
        opts: &FetchOptions,
        start: Instant,
    ) -> Option<FetchedPage> {
        let (handle, rkey) = parse_bluesky_post_url(url)?;
        let at_uri = format!("at://{handle}/app.bsky.feed.post/{rkey}");
        let mut api_url =
            Url::parse("https://public.api.bsky.app/xrpc/app.bsky.feed.getPostThread").ok()?;
        api_url
            .query_pairs_mut()
            .append_pair("uri", &at_uri)
            .append_pair("depth", "3")
            .append_pair("parentHeight", "3");

        let domain = extract_domain(url.as_str());

        let SafeHttpResponse::Body {
            status_code,
            body_bytes,
            ..
        } = self.paced_http_get(&api_url, None, None).await.ok()?
        else {
            return None;
        };
        if status_code >= 400 || body_bytes.is_empty() {
            return None;
        }
        let val: serde_json::Value = serde_json::from_slice(&body_bytes).ok()?;
        let thread = val.get("thread")?;
        let main_post = thread.get("post")?;

        // Collect parent chain (oldest -> newest)
        let mut parents = Vec::new();
        let mut cur_parent = thread.get("parent");
        for _ in 0..3 {
            let Some(pnode) = cur_parent else {
                break;
            };
            if let Some(p) = pnode.get("post") {
                parents.push(p);
            }
            cur_parent = pnode.get("parent");
        }
        parents.reverse();

        // Collect top replies sorted by likeCount descending
        let mut replies: Vec<(u64, &serde_json::Value)> = thread
            .get("replies")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|rn| {
                        let p = rn.get("post")?;
                        let likes = p.get("likeCount").and_then(|v| v.as_u64()).unwrap_or(0);
                        Some((likes, p))
                    })
                    .collect()
            })
            .unwrap_or_default();
        replies.sort_by(|a, b| b.0.cmp(&a.0));
        replies.truncate(8);

        let mut links: Vec<pirgano_core::ExtractedLink> = Vec::new();
        let mut seen_links: HashSet<String> = HashSet::new();
        let mut images: Vec<PageImage> = Vec::new();
        let mut seen_imgs: HashSet<String> = HashSet::new();
        let mut sections: Vec<String> = Vec::new();

        let format_post = |p: &serde_json::Value,
                           role: &str,
                           links: &mut Vec<pirgano_core::ExtractedLink>,
                           seen_links: &mut HashSet<String>,
                           images: &mut Vec<PageImage>,
                           seen_imgs: &mut HashSet<String>|
         -> Option<String> {
            let author_h = p
                .get("author")?
                .get("handle")?
                .as_str()
                .unwrap_or("unknown");
            let author_dn = p
                .get("author")
                .and_then(|a| a.get("displayName"))
                .and_then(|d| d.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let author_label = match author_dn {
                Some(dn) => format!("{dn} (@{author_h})"),
                None => format!("@{author_h}"),
            };
            let rec = p.get("record")?;
            let text = rec
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim();
            let created = rec.get("createdAt").and_then(|c| c.as_str()).unwrap_or("");
            let date_short = created.get(..10).unwrap_or("");
            let likes = p.get("likeCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let reposts = p.get("repostCount").and_then(|v| v.as_u64()).unwrap_or(0);

            let mut post_links = Vec::new();
            let is_media_gif = |u: &str| {
                let low = u.to_ascii_lowercase();
                let path = low.split(['?', '#']).next().unwrap_or(&low);
                low.contains("tenor.com")
                    || low.contains("giphy.com")
                    || low.contains("klipy.com")
                    || path.ends_with(".gif")
                    || path.ends_with(".mp4")
                    || path.ends_with(".webm")
            };
            // 1. External embed card
            if let Some(ext) = p.get("embed").and_then(|e| {
                e.get("external")
                    .or_else(|| e.get("media").and_then(|m| m.get("external")))
            }) {
                if let Some(u) = ext.get("uri").and_then(|v| v.as_str()).map(str::trim) {
                    if (u.starts_with("http://") || u.starts_with("https://")) && !is_media_gif(u) {
                        let t = ext
                            .get("title")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("external_link");
                        if seen_links.insert(u.to_string()) {
                            links.push(pirgano_core::ExtractedLink {
                                url: u.to_string(),
                                text: t.to_string(),
                                internal: false,
                            });
                        }
                        post_links.push(format!("[{t}]({u})"));
                    }
                }
            }
            // 2. Richtext facet links
            if let Some(facets) = rec.get("facets").and_then(|f| f.as_array()) {
                for f in facets {
                    if let Some(feats) = f.get("features").and_then(|x| x.as_array()) {
                        for feat in feats {
                            if let Some(u) = feat.get("uri").and_then(|v| v.as_str()).map(str::trim)
                            {
                                if (u.starts_with("http://") || u.starts_with("https://"))
                                    && !is_media_gif(u)
                                {
                                    if seen_links.insert(u.to_string()) {
                                        links.push(pirgano_core::ExtractedLink {
                                            url: u.to_string(),
                                            text: text.chars().take(80).collect(),
                                            internal: false,
                                        });
                                    }
                                    if !post_links.iter().any(|l| l.contains(u)) {
                                        post_links.push(u.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // 3. Embedded images
            if opts.extract_images {
                if let Some(img_arr) = p
                    .get("embed")
                    .and_then(|e| {
                        e.get("images")
                            .or_else(|| e.get("media").and_then(|m| m.get("images")))
                    })
                    .and_then(|v| v.as_array())
                {
                    for im in img_arr {
                        if let Some(full) = im.get("fullsize").and_then(|v| v.as_str()) {
                            if images.len() < 8 && seen_imgs.insert(full.to_string()) {
                                images.push(PageImage {
                                    url: full.to_string(),
                                    alt: im
                                        .get("alt")
                                        .and_then(|v| v.as_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .map(String::from),
                                    source: "bluesky".to_string(),
                                    width: None,
                                    height: None,
                                });
                            }
                        }
                    }
                }
            }

            if text.is_empty() && post_links.is_empty() {
                return None;
            }
            let mut block = format!("### {role}: {author_label}");
            if !date_short.is_empty() {
                block.push_str(&format!(" ({date_short})"));
            }
            block.push_str(&format!(" · {likes} likes · {reposts} reposts\n{text}"));
            if !post_links.is_empty() {
                block.push_str(&format!("\nLinks: {}", post_links.join(" | ")));
            }
            Some(block)
        };

        for p in parents {
            if let Some(b) = format_post(
                p,
                "Parent",
                &mut links,
                &mut seen_links,
                &mut images,
                &mut seen_imgs,
            ) {
                sections.push(b);
            }
        }
        if let Some(b) = format_post(
            main_post,
            "Post",
            &mut links,
            &mut seen_links,
            &mut images,
            &mut seen_imgs,
        ) {
            sections.push(b);
        }
        for (_, rp) in replies {
            if let Some(b) = format_post(
                rp,
                "Reply",
                &mut links,
                &mut seen_links,
                &mut images,
                &mut seen_imgs,
            ) {
                sections.push(b);
            }
        }

        if sections.is_empty() {
            return None;
        }
        let main_author = main_post
            .get("author")
            .and_then(|a| a.get("handle"))
            .and_then(|h| h.as_str())
            .map(|h| format!("@{h}"));
        let main_text = main_post
            .get("record")
            .and_then(|r| r.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let published_at = main_post
            .get("record")
            .and_then(|r| r.get("createdAt"))
            .and_then(|c| c.as_str())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        let title = format!(
            "Bluesky thread by {}: {}",
            main_author.as_deref().unwrap_or(&handle),
            main_text.chars().take(80).collect::<String>()
        );
        let content = sections.join("\n\n");
        let token_count = estimate_tokens(&content);
        let detected = detect_language(&content);

        Some(FetchedPage {
            url: raw_url.to_string(),
            final_url: url.to_string(),
            domain,
            status: FetchStatus::Ok,
            http_status: Some(status_code),
            title: Some(title),
            author: main_author,
            published_at,
            language: Some(detected),
            page_type: Some("social_thread".to_string()),
            extraction_quality: 0.95,
            content,
            token_count,
            cached: false,
            latency_ms: start.elapsed().as_millis() as u64,
            links,
            images,
            opening_hours_hints: Vec::new(),
            subpages_fetched: Vec::new(),
            content_sources: Vec::new(),
            focus_matched: None,
            render_engine: Some("bluesky_api".to_string()),
            structured_data: Vec::new(),
            versions: Vec::new(),
            error: None,
            source_trust: SourceTrust::UntrustedWeb,
        })
    }

    /// Optional Playwright renderer fallback (`PIRGANO_PLAYWRIGHT_URL`), invoked ONLY when static HTTP
    /// returns an empty JS/SPA shell. Expects a local service accepting `POST {url, block_media}`
    /// and returning JSON `{"html": "..."}` / `{"content": "..."}` or raw HTML.
    async fn try_playwright_render(&self, target_url: &str) -> Option<String> {
        let endpoint = self.cfg.fetch.playwright_url.as_deref()?.trim();
        if endpoint.is_empty() {
            return None;
        }
        let client = match self.renderer.get() {
            Some(client) => client,
            None => {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(Policy::none())
                    .retry(reqwest::retry::never())
                    .timeout(Duration::from_millis(10_000))
                    .user_agent(&self.cfg.general.user_agent)
                    .build()
                    .ok()?;
                self.renderer.get_or_init(|| client)
            }
        };

        let resp = client
            .post(endpoint)
            .json(&serde_json::json!({
                "url": target_url,
                "block_media": true,
                "timeout_ms": 9_000,
            }))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body = resp.text().await.ok()?;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
            val.get("html")
                .or_else(|| val.get("content"))
                .or_else(|| val.get("data").and_then(|d| d.get("html")))
                .and_then(|v| v.as_str())
                .map(String::from)
        } else if body.len() >= 100 {
            Some(body)
        } else {
            None
        }
    }

    /// 1-hop place subpage enrichment: scores internal links on the homepage for opening hours,
    /// visit info, access, contact, and about pages, fetches up to 3 concurrently, and merges
    /// clean text, `opening_hours_hints`, and candidate `images` back into `page`.
    async fn enrich_with_place_subpages(
        &self,
        page: &mut FetchedPage,
        sub_urls: Vec<String>,
        opts: &FetchOptions,
    ) {
        if sub_urls.is_empty() {
            return;
        }
        let sub_opts = FetchOptions {
            format: opts.format,
            max_tokens: Some(900),
            selector: None,
            extract_links: false,
            extract_images: opts.extract_images,
            follow_place_links: false, // strictly 1-hop: never recurse
            follow_links: 0,
            follow_external_links: false,
            focus_query: None,
            js_fallback: opts.js_fallback,
            force_refresh: opts.force_refresh,
            ignore_robots: false, // Only an explicit root URL can request an exemption.
            extract_schema: Vec::new(),
            versions: false,
        };

        let sub_pages: Vec<FetchedPage> = stream::iter(sub_urls)
            .map(|u| {
                let sub_opts = sub_opts.clone();
                async move { self.fetch_one_with_options(&u, &sub_opts).await }
            })
            .buffered(3)
            .collect()
            .await;

        let mut seen_hours: HashSet<String> = page
            .opening_hours_hints
            .iter()
            .map(|h| h.to_lowercase())
            .collect();
        let mut seen_imgs: HashSet<String> = page.images.iter().map(|i| i.url.clone()).collect();

        for sp in sub_pages {
            if !matches!(
                sp.status,
                FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
            ) {
                continue;
            }
            if is_garbage_or_blocked_subpage(&sp) {
                continue;
            }
            if sp.final_url == page.final_url || page.subpages_fetched.contains(&sp.final_url) {
                continue;
            }
            page.subpages_fetched.push(sp.final_url.clone());

            for h in sp.opening_hours_hints {
                if page.opening_hours_hints.len() < 12 && seen_hours.insert(h.to_lowercase()) {
                    page.opening_hours_hints.push(h);
                }
            }
            for img in sp.images {
                if page.images.len() < 12 && seen_imgs.insert(img.url.clone()) {
                    page.images.push(img);
                }
            }
            if !sp.content.trim().is_empty() {
                let sub_title = sp.title.as_deref().unwrap_or("Subpage");
                page.append_passage(
                    &format!("\n\n---\n### {sub_title} ({})\n", sp.final_url),
                    &sp.final_url,
                    sp.content.trim(),
                );
            }
        }
        page.token_count = estimate_tokens(&page.content);
    }

    /// Smart 1-hop query-guided hyperlink navigation: ranks outgoing links (HTML `<a href>` or
    /// Wikipedia `extlinks`/`langlinks`) against `opts.focus_query`, fetches up to `max_follow`
    /// top links in parallel (strictly 1-hop, SSRF & robots.txt safe), and merges their text,
    /// `opening_hours_hints`, and `images` into `page`.
    async fn enrich_with_followed_links(
        &self,
        page: &mut FetchedPage,
        all_links: &[pirgano_core::ExtractedLink],
        base_url: &str,
        opts: &FetchOptions,
        max_follow: usize,
        allow_external: bool,
    ) {
        let candidate_links = if page.links.is_empty() {
            all_links
        } else {
            &page.links
        };

        let query_ctx = opts.focus_query.as_deref().or(page.title.as_deref());
        let mut target_urls = rank_outgoing_links(
            candidate_links,
            base_url,
            query_ctx,
            allow_external,
            max_follow,
        );
        // Never re-fetch URLs already merged via `follow_place_links`
        target_urls.retain(|u| !page.subpages_fetched.contains(u));
        if target_urls.is_empty() {
            return;
        }

        let hop_opts = FetchOptions {
            format: opts.format,
            max_tokens: Some(1_000),
            selector: None,
            extract_links: false,
            extract_images: opts.extract_images,
            follow_place_links: false, // strictly 1-hop: never recurse
            follow_links: 0,
            follow_external_links: false,
            focus_query: opts.focus_query.clone(),
            js_fallback: opts.js_fallback,
            force_refresh: opts.force_refresh,
            ignore_robots: false,
            extract_schema: Vec::new(),
            versions: false,
        };

        let hop_pages: Vec<FetchedPage> = stream::iter(target_urls)
            .map(|u| {
                let hop_opts = hop_opts.clone();
                async move { self.fetch_one_with_options(&u, &hop_opts).await }
            })
            .buffered(3)
            .collect()
            .await;

        let mut seen_hours: HashSet<String> = page
            .opening_hours_hints
            .iter()
            .map(|h| h.to_lowercase())
            .collect();
        let mut seen_imgs: HashSet<String> = page.images.iter().map(|i| i.url.clone()).collect();

        for sp in hop_pages {
            if !matches!(
                sp.status,
                FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
            ) {
                continue;
            }
            if is_garbage_or_blocked_subpage(&sp) {
                continue;
            }
            if sp.final_url == page.final_url || page.subpages_fetched.contains(&sp.final_url) {
                continue;
            }
            page.subpages_fetched.push(sp.final_url.clone());
            for h in sp.opening_hours_hints {
                if page.opening_hours_hints.len() < 12 && seen_hours.insert(h.to_lowercase()) {
                    page.opening_hours_hints.push(h);
                }
            }
            for img in sp.images {
                if page.images.len() < 12 && seen_imgs.insert(img.url.clone()) {
                    page.images.push(img);
                }
            }
            if !sp.content.trim().is_empty() {
                let sub_title = sp.title.as_deref().unwrap_or("Linked source");
                page.append_passage(
                    &format!(
                        "\n\n---\n### Linked Source: {sub_title} ({})\n",
                        sp.final_url
                    ),
                    &sp.final_url,
                    sp.content.trim(),
                );
            }
        }
        page.token_count = estimate_tokens(&page.content);
    }

    async fn check_robots(&self, url: &Url) -> Result<bool> {
        let path_q = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        Ok(self.robots_rules(url).await?.is_allowed(&path_q))
    }

    pub(crate) async fn robots_rules(&self, url: &Url) -> Result<RobotsRules> {
        let origin = url.origin().ascii_serialization();
        if let Some(rules) = self.robots.get(&origin).await {
            return Ok(rules);
        }

        let robots_url = Url::parse(&format!("{origin}/robots.txt"))
            .map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
        // Queueing behind another read of the site must not use up the wait for its answer.
        let _turn = match &self.lane {
            Some(lane) => Some(lane.enter(&robots_url).await?),
            None => None,
        };
        if let Some(rules) = self.robots.get(&origin).await {
            return Ok(rules);
        }
        let rules = match tokio::time::timeout(
            Duration::from_millis(self.cfg.fetch.robots_timeout_ms),
            self.safe_http_get(&robots_url, None, None, None),
        )
        .await
        {
            Ok(Ok(SafeHttpResponse::Body {
                status_code: 200..=299,
                body_bytes,
                ..
            })) => RobotsRules::parse(&String::from_utf8_lossy(&body_bytes), "pirgano"),
            Ok(Ok(SafeHttpResponse::Body {
                status_code: 400..=428 | 430..=499,
                ..
            })) => RobotsRules::default(),
            // Never cache permission to crawl when robots is temporarily unavailable.
            Err(_) => return Err(PirganoError::Timeout("robots.txt".into())),
            Ok(Err(err)) => return Err(err),
            Ok(Ok(SafeHttpResponse::Body { status_code, .. })) => {
                return Err(PirganoError::Http(format!(
                    "robots.txt unavailable (HTTP {status_code})"
                )));
            }
            Ok(Ok(SafeHttpResponse::NotModified)) => {
                return Err(PirganoError::Http("unexpected 304 for robots.txt".into()));
            }
        };
        self.robots.insert(origin, rules.clone()).await;
        Ok(rules)
    }

    async fn safe_http_get(
        &self,
        initial_url: &Url,
        etag: Option<&str>,
        last_modified: Option<&str>,
        truncate_at_bytes: Option<usize>,
    ) -> Result<SafeHttpResponse> {
        self.http_get_inner(
            initial_url,
            etag,
            last_modified,
            truncate_at_bytes,
            Gate::Internal,
        )
        .await
    }

    async fn paced_http_get(
        &self,
        initial_url: &Url,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<SafeHttpResponse> {
        self.http_get_inner(initial_url, etag, last_modified, None, Gate::Fetch)
            .await
    }

    /// Download an explicit scrape input. Check origin, robots and pacing on every hop.
    /// Optional retries consume the same quota. Text comes back as UTF-8.
    pub async fn scrape_body(&self, url: &Url) -> Result<(Url, Vec<u8>)> {
        let response = self
            .scrape_conditional(url, None, None)
            .await?
            .ok_or_else(|| PirganoError::Http("unexpected 304".into()))?;
        Ok((response.url, response.bytes))
    }

    pub async fn scrape_conditional(
        &self,
        url: &Url,
        etag: Option<&str>,
        modified: Option<&str>,
    ) -> Result<Option<ScrapeBody>> {
        let host = extract_domain(url.as_str());
        let mut attempt = 1;
        let max_attempts = 1 + self.cfg.fetch.scrape_retries.min(MAX_SCRAPE_RETRIES);
        let response = loop {
            self.pacer.cooled(&host).await;
            let result = {
                let _permit = self
                    .semaphore
                    .acquire()
                    .await
                    .map_err(|e| PirganoError::Http(e.to_string()))?;
                self.http_get_inner(url, etag, modified, None, Gate::Scrape)
                    .await
            };
            let (transient, throttled) = match &result {
                Ok(SafeHttpResponse::Body { status_code, .. }) => (
                    matches!(status_code, 408 | 429 | 502 | 503 | 504),
                    matches!(status_code, 429 | 503),
                ),
                Err(PirganoError::Timeout(_)) => (true, false),
                Err(PirganoError::Http(m)) => (m.starts_with(TRANSPORT_ERROR), false),
                _ => (false, false),
            };
            if !transient || attempt == max_attempts {
                break result?;
            }
            debug!("retrying scrape for {host} after attempt {attempt}");
            // The pacer already delays the next attempt after a 429 or 503.
            if !throttled {
                tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
            }
            attempt += 1;
        };
        match response {
            SafeHttpResponse::Body {
                final_url,
                status_code: 200..=299,
                content_type,
                body_bytes,
                etag,
                last_modified,
            } => {
                let final_url =
                    Url::parse(&final_url).map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
                let direct = &final_url == url;
                Ok(Some(ScrapeBody {
                    bytes: text_to_utf8(body_bytes, &content_type, final_url.as_str()),
                    url: final_url,
                    etag: etag.filter(|_| direct),
                    last_modified: last_modified.filter(|_| direct),
                }))
            }
            SafeHttpResponse::Body { status_code, .. } => {
                Err(PirganoError::Http(format!("HTTP {status_code}")))
            }
            SafeHttpResponse::NotModified if etag.is_some() || modified.is_some() => Ok(None),
            SafeHttpResponse::NotModified => Err(PirganoError::Http("unexpected 304".into())),
        }
    }

    async fn http_get_inner(
        &self,
        initial_url: &Url,
        etag: Option<&str>,
        last_modified: Option<&str>,
        truncate_at_bytes: Option<usize>,
        gate: Gate,
    ) -> Result<SafeHttpResponse> {
        self.http_get(
            initial_url,
            etag,
            last_modified,
            truncate_at_bytes,
            gate,
            None,
        )
        .await
    }

    pub(crate) async fn document_get(
        &self,
        url: &Url,
        follow: Follow,
        http: &mut pirgano_core::DocumentHttp,
    ) -> Result<SafeHttpResponse> {
        self.http_get(url, None, None, None, Gate::Document(follow), Some(http))
            .await
    }

    pub(crate) async fn document_index_get(&self, url: &Url) -> Result<SafeHttpResponse> {
        self.http_get_inner(url, None, None, None, Gate::DocumentIndex)
            .await
    }

    /// Returns the answer and, for a redirect, its unfollowed target.
    pub(crate) async fn document_robots_get(
        &self,
        url: &Url,
    ) -> Result<(SafeHttpResponse, Option<String>)> {
        let mut seen = pirgano_core::DocumentHttp::default();
        let answer = self
            .http_get(url, None, None, None, Gate::DocumentRobots, Some(&mut seen))
            .await?;
        Ok((answer, seen.location))
    }

    async fn http_get(
        &self,
        initial_url: &Url,
        etag: Option<&str>,
        last_modified: Option<&str>,
        truncate_at_bytes: Option<usize>,
        gate: Gate,
        mut observation: Option<&mut pirgano_core::DocumentHttp>,
    ) -> Result<SafeHttpResponse> {
        let mut current = initial_url.clone();
        let timeout = Duration::from_millis(self.cfg.fetch.timeout_ms);
        let max_bytes = truncate_at_bytes.unwrap_or(match gate {
            Gate::DocumentRobots | Gate::DocumentIndex => {
                self.cfg.fetch.max_body_bytes.min(512 * 1024)
            }
            Gate::Document(_) => self.cfg.fetch.max_body_bytes.min(5 * 1024 * 1024),
            _ => self.cfg.fetch.max_body_bytes,
        });

        let mut robots_moved = false;
        for hop in 0..=self.cfg.fetch.max_redirects {
            // This happens before DNS, even for robots redirects and site shortcuts.
            if !self.allows(&current) {
                return Err(PirganoError::DomainBlocked);
            }
            let document = matches!(
                gate,
                Gate::Document(_) | Gate::DocumentRobots | Gate::DocumentIndex
            );
            let resolved = if document {
                if !crate::document::valid_http_url(&current) {
                    return Err(PirganoError::InvalidUrl("invalid document target".into()));
                }
                self.document_ssrf.validate_and_resolve(&current).await?
            } else {
                self.ssrf.validate_and_resolve(&current).await?
            };
            if matches!(gate, Gate::Document(_) | Gate::DocumentIndex) {
                let rules =
                    Box::pin(self.strict_document_robots(&current, observation.as_deref_mut()))
                        .await;
                let path = &current[url::Position::BeforePath..url::Position::AfterQuery];
                let robot_state = match &rules {
                    Ok(rules) if rules.is_allowed(path) => pirgano_core::DocumentRobots::Allowed,
                    Ok(_) => pirgano_core::DocumentRobots::Denied,
                    Err(_) => pirgano_core::DocumentRobots::Unavailable,
                };
                if let Some(obs) = observation.as_deref_mut() {
                    obs.robots = robot_state;
                }
                // The robots file only answers over HTTPS, or with or without
                // `www.`: read that page under the rules published there.
                if let Gate::Document(follow @ Follow::Site) = gate
                    && rules.is_err()
                    && !robots_moved
                    && let Some(robots) = observation
                        .as_deref()
                        .and_then(|obs| obs.robots_location.as_deref())
                        .and_then(|target| current.join(target).ok())
                    && robots.scheme() == "https"
                    && robots.path() == "/robots.txt"
                    && robots.origin() != current.origin()
                    && follow.allows(initial_url, &robots)
                {
                    let mut secure = robots;
                    secure.set_path(current.path());
                    secure.set_query(current.query());
                    secure.set_fragment(None);
                    robots_moved = true;
                    current = secure;
                    continue;
                }
                rules?;
                if robot_state != pirgano_core::DocumentRobots::Allowed {
                    return Err(PirganoError::RobotsDisallowed("document path".into()));
                }
            }
            if hop > 0
                && gate == Gate::Fetch
                && self.cfg.fetch.respect_robots
                && !Box::pin(self.check_robots(&current)).await?
            {
                return Err(PirganoError::RobotsDisallowed("redirect target".into()));
            }
            if gate == Gate::Scrape {
                if current.origin() != initial_url.origin()
                    || !current.username().is_empty()
                    || current.password().is_some()
                {
                    return Err(PirganoError::Http(
                        "scrape redirect outside origin or with credentials".into(),
                    ));
                }
                if !Box::pin(self.check_robots(&current)).await? {
                    return Err(PirganoError::Http("scrape disallowed by robots.txt".into()));
                }
            }
            let _turn = match &self.lane {
                Some(lane) if gate != Gate::Internal => Some(lane.enter(&current).await?),
                _ => None,
            };
            let ticket = if gate == Gate::Internal {
                None
            } else {
                let host = extract_domain(current.as_str());
                let quota = self.limiter.until_key_ready(&host);
                let ticket = self.pacer.acquire(&host, quota).await.map_err(|r| {
                    PirganoError::Http(format!(
                        "{COOLDOWN_ERROR}: HTTP {}, retry after {}s",
                        r.status,
                        r.wait.as_secs_f64().ceil()
                    ))
                })?;
                Some(ticket)
            };

            // Validate every hop above. Never reuse connections across origins or DNS pins.
            let origin_key = current.origin().ascii_serialization();
            let key = (
                if document {
                    format!("document:{origin_key}")
                } else {
                    origin_key
                },
                resolved.pinned_addr,
            );
            let client = self
                .clients
                .try_get_with(key, async {
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(Policy::none())
                        .retry(reqwest::retry::never())
                        .timeout(timeout)
                        .user_agent(if document {
                            crate::document::USER_AGENT
                        } else {
                            &self.cfg.general.user_agent
                        })
                        // The URL's own spelling: a trailing dot must not bypass the pin.
                        .resolve(
                            current.host_str().unwrap_or(&resolved.host),
                            resolved.pinned_addr,
                        )
                        .build()
                })
                .await
                .map_err(|e| PirganoError::Http(e.to_string()))?;

            let mut req = client.get(current.as_str()).header(
                reqwest::header::ACCEPT,
                "text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.9, text/plain;q=0.8, application/pdf;q=0.7, application/json;q=0.7, */*;q=0.5",
            );
            if hop == 0 {
                if let Some(tag) = etag {
                    req = req.header(IF_NONE_MATCH, tag);
                }
                if let Some(lm) = last_modified {
                    req = req.header(IF_MODIFIED_SINCE, lm);
                }
            }

            if let Some(obs) = observation.as_deref_mut() {
                obs.content_attempts += 1;
            }
            let resp = req.send().await.map_err(|e| {
                if e.is_timeout() {
                    PirganoError::Timeout(e.to_string())
                } else {
                    PirganoError::Http(format!("{TRANSPORT_ERROR}{e}"))
                }
            })?;

            let status = resp.status();
            if status.as_u16() == 429
                && let Some(lane) = &self.lane
            {
                lane.stop(&current);
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok());
            if let Some(observation) = observation.as_deref_mut() {
                observation.observe(hop, status.as_u16(), location, current.as_str());
                observation.cache_seconds = crate::document::document_cache_seconds(resp.headers());
            }
            if let Some(ticket) = ticket {
                let retry_after = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok());
                self.pacer.observe(ticket, status.as_u16(), retry_after);
            }
            if document && !status.is_success() {
                match gate {
                    Gate::Document(follow)
                        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                            && hop < self.cfg.fetch.max_redirects =>
                    {
                        if let Some(target) = location
                            .and_then(|loc| current.join(loc).ok())
                            .filter(|target| {
                                follow.allows(initial_url, target)
                                    && !(current.scheme() == "https" && target.scheme() == "http")
                            })
                        {
                            current = target;
                            current.set_fragment(None);
                            continue;
                        }
                    }
                    _ => {}
                }
                return Ok(SafeHttpResponse::Body {
                    final_url: current.to_string(),
                    status_code: status.as_u16(),
                    body_bytes: Vec::new(),
                    content_type: String::new(),
                    etag: None,
                    last_modified: None,
                });
            }

            if status.as_u16() == 304 {
                if hop != 0 {
                    return Err(PirganoError::Http("unexpected 304 on redirect".into()));
                }
                return Ok(SafeHttpResponse::NotModified);
            }

            if status.is_redirection() {
                if hop == self.cfg.fetch.max_redirects {
                    return Err(PirganoError::Http("too many redirects".to_string()));
                }
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| PirganoError::Http("redirect missing Location".to_string()))?;
                current = current
                    .join(loc)
                    .map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
                // Reading a small body lets the connection be reused.
                if resp.content_length().is_some_and(|n| n <= 64 * 1024) {
                    let _ = resp.bytes().await;
                }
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
                        return Err(PirganoError::TooLarge { max_bytes });
                    }
                }
            }

            let mut stream = resp.bytes_stream();
            let mut buf = Vec::with_capacity(32 * 1024);
            while let Some(chunk) = stream.next().await {
                let bytes =
                    chunk.map_err(|e| PirganoError::Http(format!("{TRANSPORT_ERROR}{e}")))?;
                if buf.len() + bytes.len() > max_bytes {
                    if truncate_at_bytes.is_some() {
                        let remain = max_bytes.saturating_sub(buf.len());
                        buf.extend_from_slice(&bytes[..remain]);
                        break;
                    }
                    if !document {
                        warn!("response exceeded max_body_bytes for {}", current);
                    }
                    return Err(PirganoError::TooLarge { max_bytes });
                }
                buf.extend_from_slice(&bytes);
            }

            return Ok(SafeHttpResponse::Body {
                final_url: current.to_string(),
                status_code: status.as_u16(),
                content_type,
                body_bytes: buf,
                etag: resp_etag,
                last_modified: resp_lm,
            });
        }

        Err(PirganoError::Http("redirect loop".to_string()))
    }
}

pub(crate) enum SafeHttpResponse {
    NotModified,
    Body {
        final_url: String,
        status_code: u16,
        content_type: String,
        body_bytes: Vec<u8>,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

/// Decode text as a browser would: BOM, then the HTTP charset, then `<meta>` for HTML.
/// Without a declaration it is UTF-8, or windows-1252 if it does not look like UTF-8.
pub(crate) fn decode_text<'a>(body: &'a [u8], content_type: &str) -> Cow<'a, str> {
    if let Some((encoding, bom)) = Encoding::for_bom(body) {
        return encoding.decode_without_bom_handling(&body[bom..]).0;
    }
    let content_type = content_type.to_ascii_lowercase();
    let is_html = content_type.is_empty() || content_type.contains("html");
    let declared = charset_param(content_type.as_bytes())
        .or_else(|| is_html.then(|| meta_charset(body)).flatten());
    if let Some(encoding) = declared {
        return encoding.decode_without_bom_handling(body).0;
    }
    let utf8 = String::from_utf8_lossy(body);
    if let Cow::Owned(text) = &utf8 {
        // A few stray bytes in UTF-8 text must not turn every accent into mojibake.
        let bad = text.matches('\u{fffd}').count();
        let non_ascii = text.chars().filter(|c| !c.is_ascii()).count();
        if non_ascii - bad <= bad {
            return WINDOWS_1252.decode_without_bom_handling(body).0;
        }
    }
    utf8
}

/// Transcode textual scrape inputs. Binary types keep their bytes, and so do PDFs from their
/// header on, which is what the scraper looks for.
fn text_to_utf8(mut body: Vec<u8>, content_type: &str, url: &str) -> Vec<u8> {
    if is_pdf(&body, content_type, url) {
        body.drain(..pdf_start(&body).unwrap_or(0));
        return body;
    }
    let ct = content_type.to_ascii_lowercase();
    let textual = ct.is_empty() || ["html", "text/", "xml"].iter().any(|t| ct.contains(t));
    if !textual {
        return body;
    }
    decode_text(&body, content_type).into_owned().into_bytes()
}

/// The `charset` parameter of a `Content-Type` value.
fn charset_param(content_type: &[u8]) -> Option<&'static Encoding> {
    content_type.split(|&b| b == b';').find_map(|param| {
        let eq = param.iter().position(|&b| b == b'=')?;
        if !param[..eq].trim_ascii().eq_ignore_ascii_case(b"charset") {
            return None;
        }
        let label = param[eq + 1..].trim_ascii();
        let quoted = |b: &u8| matches!(b, b'"' | b'\'');
        let label = label.strip_prefix(b"\"").unwrap_or(label);
        let end = label.iter().position(quoted).unwrap_or(label.len());
        Encoding::for_label(&label[..end])
    })
}

/// Find `<meta charset>` or its `http-equiv` form near the start, ignoring comments.
fn meta_charset(body: &[u8]) -> Option<&'static Encoding> {
    let mut rest = &body[..body.len().min(4_096)];
    while let Some(start) = rest.iter().position(|&b| b == b'<') {
        rest = &rest[start + 1..];
        if let Some(comment) = rest.strip_prefix(b"!--") {
            let end = comment.windows(3).position(|w| w == b"-->")?;
            rest = &comment[end + 3..];
            continue;
        }
        if !rest.first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let len = rest
            .iter()
            .position(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
            .unwrap_or(rest.len());
        let is_meta = rest[..len].eq_ignore_ascii_case(b"meta");
        rest = &rest[len..];
        let (mut direct, mut content, mut pragma) = (None, None, false);
        while let Some((name, value, tail)) = html_attribute(rest) {
            rest = tail;
            if name.eq_ignore_ascii_case(b"charset") {
                direct = Encoding::for_label(value);
            } else if name.eq_ignore_ascii_case(b"content") {
                content = charset_param(value);
            } else if name.eq_ignore_ascii_case(b"http-equiv") {
                pragma = value.eq_ignore_ascii_case(b"content-type");
            }
        }
        if let Some(found) = direct.or(content.filter(|_| pragma))
            && is_meta
        {
            // An ASCII-readable declaration cannot really be UTF-16 (HTML standard).
            return Some(if found == UTF_16LE || found == UTF_16BE {
                UTF_8
            } else if found == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                found
            });
        }
    }
    None
}

/// Split the next attribute off the inside of a tag: `(name, value, rest)`.
fn html_attribute(mut tag: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    while tag
        .first()
        .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
    {
        tag = &tag[1..];
    }
    if tag.first().is_none_or(|&b| b == b'>') {
        return None;
    }
    let len = tag[1..]
        .iter()
        .position(|b| b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/'))
        .map_or(tag.len(), |i| i + 1);
    let (name, rest) = tag.split_at(len);
    let rest = rest.trim_ascii_start();
    let Some(value) = rest.strip_prefix(b"=") else {
        return Some((name, b"", rest));
    };
    let value = value.trim_ascii_start();
    if let Some(&quote @ (b'"' | b'\'')) = value.first() {
        let end = value[1..].iter().position(|&b| b == quote)? + 1;
        return Some((name, &value[1..end], &value[end + 1..]));
    }
    let len = value
        .iter()
        .position(|b| b.is_ascii_whitespace() || *b == b'>')
        .unwrap_or(value.len());
    Some((name, &value[..len], &value[len..]))
}

/// Whether a cached page can answer a request for its links. An HTML page without links may
/// have been read without asking for them, or by a version that did not record it; the other
/// types never depend on that option.
fn links_are_known(entry: &CachedPageEntry) -> bool {
    let page = &entry.page;
    entry.links_extracted
        || !page.links.is_empty()
        || matches!(
            page.page_type.as_deref(),
            Some("pdf" | "markdown" | "json" | "text" | "wikipedia" | "social_thread")
        )
}

/// For callers that already run on a blocking thread and hold their own permit.
pub(crate) async fn extract_response_bytes(
    body_bytes: &[u8],
    content_type: &str,
    final_url: &str,
    format: FetchFormat,
    extract_links: bool,
    extract_images: bool,
    selector: Option<&str>,
) -> crate::extract::ExtractedDocument {
    extract_bytes(
        body_bytes,
        content_type,
        final_url,
        format,
        extract_links,
        extract_images,
        selector,
    )
}

fn extract_bytes(
    body_bytes: &[u8],
    content_type: &str,
    final_url: &str,
    format: FetchFormat,
    extract_links: bool,
    extract_images: bool,
    selector: Option<&str>,
) -> crate::extract::ExtractedDocument {
    let ct_lower = content_type.to_ascii_lowercase();
    if is_pdf(body_bytes, content_type, final_url) {
        return extract_pdf_bytes(body_bytes, final_url);
    }

    let body = decode_text(body_bytes, content_type);
    if ct_lower.contains("text/markdown") {
        return extract_plain_or_json(&body, "text/markdown", final_url);
    }
    if is_html(content_type) {
        return extract_html_full(
            &body,
            final_url,
            format,
            extract_links,
            extract_images,
            selector,
        );
    }
    if ct_lower.contains("text/") || ct_lower.contains("json") || ct_lower.contains("xml") {
        return extract_plain_or_json(&body, &ct_lower, final_url);
    }

    empty_document(FetchStatus::UnsupportedContentType)
}

fn is_html(content_type: &str) -> bool {
    let content_type = content_type.to_ascii_lowercase();
    content_type.is_empty()
        || content_type.contains("html") && !content_type.contains("text/markdown")
}

/// The type of what a browser returns.
pub(crate) const RENDERED_HTML: &str = "text/html; charset=utf-8";

/// Everything that one request wants from an HTML page.
#[derive(Serialize, Deserialize)]
pub(crate) struct PageJob {
    content_type: String,
    url: String,
    format: FetchFormat,
    links: bool,
    images: bool,
    selector: Option<String>,
    schema: Vec<String>,
    versions: bool,
    place_links: bool,
    follow_links: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PageRead {
    doc: crate::extract::ExtractedDocument,
    structured_data: Vec<serde_json::Value>,
    versions: Vec<pirgano_core::PageVersion>,
    /// Pages of the same place to read next.
    place_links: Vec<String>,
    /// All the links, when the request follows them and did not ask for them in `doc`.
    links: Vec<pirgano_core::ExtractedLink>,
}

impl From<crate::extract::ExtractedDocument> for PageRead {
    fn from(doc: crate::extract::ExtractedDocument) -> Self {
        Self {
            doc,
            structured_data: Vec::new(),
            versions: Vec::new(),
            place_links: Vec::new(),
            links: Vec::new(),
        }
    }
}

impl PageJob {
    fn new(content_type: &str, url: &str, opts: &FetchOptions) -> Self {
        Self {
            content_type: content_type.to_owned(),
            url: url.to_owned(),
            format: opts.format,
            links: opts.extract_links,
            images: opts.extract_images,
            selector: opts.selector.clone(),
            schema: opts.extract_schema.clone(),
            versions: opts.versions,
            place_links: opts.follow_place_links,
            follow_links: opts.follow_links > 0,
        }
    }
}

impl From<PageJob> for Job {
    fn from(job: PageJob) -> Self {
        Self::Page(job)
    }
}

impl Work for PageJob {
    type Answer = PageRead;

    fn run(&self, body: &[u8]) -> PageRead {
        let (html, url) = (decode_text(body, &self.content_type), &self.url);
        let selector = self.selector.as_deref();
        let doc = extract_html_full(&html, url, self.format, self.links, self.images, selector);
        let mut read = PageRead::from(doc);
        if !self.schema.is_empty() {
            let data = contained(url, || extract_jsonld_by_schema(&html, &self.schema));
            read.structured_data = data.unwrap_or_default();
        }
        if self.versions {
            let (declared, versions) =
                contained(url, || page_versions(&html, url)).unwrap_or_default();
            let known = page_language(declared.as_deref(), &read.doc.content);
            read.doc.language = known;
            read.versions = versions;
        }
        if self.place_links {
            read.place_links = rank_place_subpage_links(&html, url, 3);
        }
        if self.follow_links && read.doc.links.is_empty() {
            read.links = extract_links_from_html(&html, url);
        }
        read
    }
}

/// A page that makes an extractor panic is one unreadable page, not the end of its batch.
fn contained<T>(url: &str, extract: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(extract))
        .inspect_err(|_| warn!("the extraction of {url} panicked"))
        .ok()
}

fn empty_document(status: FetchStatus) -> crate::extract::ExtractedDocument {
    crate::extract::ExtractedDocument {
        status,
        title: None,
        author: None,
        published_at: None,
        language: None,
        page_type: None,
        extraction_quality: 0.0,
        content: String::new(),
        token_count: 0,
        links: Vec::new(),
        images: Vec::new(),
        opening_hours_hints: Vec::new(),
    }
}

/// Detects standard Wikipedia article URLs (`https://<lang>.wikipedia.org/wiki/<Title>`) and
/// returns `(lang, raw_encoded_title)` while skipping special/edit/category namespaces.
pub fn parse_wikipedia_article_url(url: &Url) -> Option<(String, String)> {
    if url.query().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let lang = host.strip_suffix(".wikipedia.org")?;
    if lang.is_empty() || lang.contains('.') || lang == "www" || lang == "m" {
        return None;
    }
    let raw_title = url.path().strip_prefix("/wiki/")?;
    if raw_title.is_empty() || raw_title.contains('/') {
        return None;
    }
    let low = raw_title.to_ascii_lowercase();
    if [
        "special:",
        "especial:",
        "category:",
        "categor%c3%ada:",
        "file:",
        "archivo:",
        "template:",
        "help:",
        "talk:",
        "wikipedia:",
        "portal:",
    ]
    .iter()
    .any(|ns| low.starts_with(ns))
    {
        return None;
    }
    Some((lang.to_string(), raw_title.to_string()))
}

/// Detects Bluesky post URLs (`https://bsky.app/profile/<handle_or_did>/post/<rkey>`).
pub fn parse_bluesky_post_url(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "bsky.app" && host != "www.bsky.app" {
        return None;
    }
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() >= 4 && segs[0] == "profile" && segs[2] == "post" {
        let handle = segs[1].trim();
        let rkey = segs[3].trim();
        if !handle.is_empty() && !rkey.is_empty() {
            return Some((handle.to_string(), rkey.to_string()));
        }
    }
    None
}

/// Decodes `+` as space and `%XX` UTF-8 escape sequences in URL path segments.
pub use pirgano_core::url_norm::parse_map_redirect_url;

fn enrich_from_map_redirect_url(page: &mut FetchedPage) {
    let Some((name, address, coords)) = parse_map_redirect_url(&page.final_url) else {
        return;
    };
    let mut md = format!("# {name}\n");
    if let Some(ref addr) = address {
        md.push_str(&format!("\n- **Address:** {addr}"));
    }
    if let Some((lat, lon)) = coords {
        md.push_str(&format!("\n- **Coordinates:** {lat:.6}, {lon:.6}"));
    }
    md.push_str(
        "\n- **Source:** Resolved HTTP redirect URL (map HTML is a JS SPA and was not scraped)",
    );
    md.push_str("\n- **Next step:** Pivot with `web_search` using the decoded name, district/city, or native-language name (and `near` coordinates if available) to retrieve official websites, opening hours, and local press.");

    page.status = FetchStatus::Ok;
    page.title = Some(name);
    page.page_type = Some("map_redirect".to_string());
    page.render_engine = Some("map_url_parser".to_string());
    page.extraction_quality = 0.85;
    page.token_count = estimate_tokens(&md);
    page.content = md;
}

/// Suggest an official, clean, low-overhead representation for well-known public sites:
/// - arXiv `abs/<id>` or `pdf/<id>` -> official `https://arxiv.org/html/<id>` (clean HTML5!)
/// - GitHub repo root `github.com/<owner>/<repo>` -> raw `README.md` (clean native Markdown!)
pub fn suggest_clean_shortcut(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    if host == "arxiv.org" || host == "www.arxiv.org" {
        if segs.len() == 2 && (segs[0] == "abs" || segs[0] == "pdf") {
            let id = segs[1].strip_suffix(".pdf").unwrap_or(segs[1]);
            if !id.is_empty() {
                return Some(format!("https://arxiv.org/html/{id}"));
            }
        }
    }

    if (host == "github.com" || host == "www.github.com")
        && segs.len() == 2
        && url.query().is_none()
    {
        let owner = segs[0];
        let repo = segs[1];
        if !matches!(
            owner,
            "topics" | "explore" | "settings" | "orgs" | "search" | "features" | "pricing"
        ) {
            return Some(format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/HEAD/README.md"
            ));
        }
    }

    None
}

fn fetch_failure_status(err: &PirganoError) -> FetchStatus {
    match err {
        PirganoError::DomainBlocked => FetchStatus::Blocked,
        PirganoError::SsrfBlocked(_) => FetchStatus::SsrfBlocked,
        PirganoError::Timeout(_) => FetchStatus::Timeout,
        PirganoError::TooLarge { .. } => FetchStatus::TooLarge,
        PirganoError::RobotsDisallowed(_) => FetchStatus::RobotsDisallowed,
        PirganoError::UnsupportedContentType(_) => FetchStatus::UnsupportedContentType,
        PirganoError::Http(m) if m.starts_with(COOLDOWN_ERROR) => FetchStatus::Blocked,
        _ => FetchStatus::Error,
    }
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
        images: Vec::new(),
        opening_hours_hints: Vec::new(),
        subpages_fetched: Vec::new(),
        content_sources: Vec::new(),
        focus_matched: None,
        render_engine: None,
        structured_data: Vec::new(),
        versions: Vec::new(),
        error: Some(msg.to_string()),
        source_trust: SourceTrust::UntrustedWeb,
    }
}

/// Deterministic post-fetch gate for auto-followed 1-hop subpages (`follow_links` /
/// `follow_place_links`): drops HTTP 200 WAF/Cloudflare/CAPTCHA challenges, soft-404s,
/// parked domains, and short cookie/login walls so they never pollute the parent page's
/// context window. Deliberately does NOT judge topical relevance — the LLM decides that.
pub(crate) fn is_garbage_or_blocked_subpage(sp: &FetchedPage) -> bool {
    // Always trust structured API/URL-metadata shortcuts.
    if matches!(
        sp.render_engine.as_deref(),
        Some("map_url_parser" | "bluesky_api" | "wikipedia_api")
    ) {
        return false;
    }

    let trimmed = sp.content.trim();
    let char_len = trimmed.chars().count();
    if char_len < 80 && sp.opening_hours_hints.is_empty() {
        return true;
    }

    // Only check block/error signatures on short-to-medium pages so long real articles that
    // happen to mention "captcha" or "cookies" in prose are never falsely discarded.
    if char_len < 2_500 {
        let title_low = sp.title.as_deref().unwrap_or("").to_ascii_lowercase();
        let combined = format!("{title_low}\n{}", trimmed.to_ascii_lowercase());

        const BLOCK_SIGNATURES: &[&str] = &[
            "just a moment",
            "checking your browser",
            "attention required! | cloudflare",
            "verify you are human",
            "enable javascript and cookies",
            "please turn javascript on",
            "pardon our interruption",
            "access denied",
            "request blocked",
            "bot protection",
            "ddos-guard",
            "are you a robot",
            "404 not found",
            "page not found",
            "página no encontrada",
            "pagina no encontrada",
            "error 404",
            "this domain is for sale",
            "domain is parked",
            "buy this domain",
        ];
        if BLOCK_SIGNATURES.iter().any(|sig| combined.contains(sig)) {
            return true;
        }

        if char_len < 900 {
            const WALL_SIGNATURES: &[&str] = &[
                "before you continue to google",
                "accept all cookies",
                "we value your privacy",
                "sign in to continue",
                "log in to continue",
                "create an account to continue",
                "subscribe to continue reading",
                "captcha",
            ];
            if WALL_SIGNATURES.iter().any(|sig| combined.contains(sig)) {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_redirect_keeps_the_host_and_never_leaves_https() {
        let url = |raw: &str| Url::parse(raw).unwrap();
        for (from, to, site) in [
            ("http://a.test/x", "https://a.test/x", true),
            ("http://a.test/", "https://www.a.test/home", true),
            ("https://www.a.test/", "https://a.test/", true),
            ("https://a.test/", "http://a.test/", false),
            ("https://a.test/", "https://b.a.test/", false),
            ("https://a.test/", "https://a.test.evil.test/", false),
            ("https://a.test/", "https://a.test:8443/", false),
            ("https://a.test/", "https://u:p@a.test/", false),
        ] {
            assert_eq!(Follow::Site.allows(&url(from), &url(to)), site, "{to}");
        }
        assert!(!Follow::Origin.allows(&url("http://a.test/"), &url("https://a.test/")));
        assert!(!Follow::None.allows(&url("http://a.test/"), &url("http://a.test/x")));
    }

    #[tokio::test]
    async fn burst_is_shared_by_clones_and_scoped_to_each_host() {
        for (rate, burst, expected) in
            [(2, None, 2), (1, None, 1), (2, Some(3), 3), (2, Some(1), 1)]
        {
            let mut cfg = PirganoConfig::default();
            cfg.fetch.per_domain_rps = rate;
            cfg.fetch.per_domain_burst = burst.and_then(NonZeroU32::new);
            let f = Fetcher::new(Arc::new(cfg), CacheStore::open_in_memory().unwrap()).unwrap();
            let host = "a.example".to_owned();
            for _ in 0..expected {
                assert!(f.limiter.check_key(&host).is_ok());
            }
            assert!(f.clone().limiter.check_key(&host).is_err());
            assert!(f.limiter.check_key(&"b.example".to_owned()).is_ok());
        }
    }

    /// Serve one canned reply per connection on loopback. robots.txt is always missing.
    fn serve(replies: Vec<&'static [u8]>) -> (Url, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/list", listener.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                let reply: &[u8] = if path == "/robots.txt" {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    log.lock().unwrap().push(path);
                    replies.next().unwrap_or(b"")
                };
                let _ = stream.write_all(reply);
            }
        });
        (Url::parse(&url).unwrap(), seen)
    }

    fn local_fetcher(allow_private: bool) -> Fetcher {
        with_retries(allow_private, 0)
    }

    fn with_retries(allow_private: bool, retries: u8) -> Fetcher {
        let mut cfg = PirganoConfig::default();
        cfg.fetch.allow_private_ips = allow_private;
        cfg.fetch.scrape_retries = retries;
        Fetcher::new(Arc::new(cfg), CacheStore::open_in_memory().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn scrape_retries_throttling_and_returns_utf8() {
        let (url, seen) = serve(vec![
            b"HTTP/1.1 503 Busy\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=ISO-8859-1\r\nContent-Length: 11\r\nConnection: close\r\n\r\n<p>Caf\xe9</p>",
        ]);
        let start = Instant::now();
        let (_, body) = with_retries(true, 1).scrape_body(&url).await.unwrap();
        assert_eq!(body, "<p>Café</p>".as_bytes());
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(start.elapsed() >= Duration::from_millis(900), "no slowdown");
    }

    #[tokio::test]
    async fn scrape_retries_are_bounded_and_skip_permanent_errors() {
        const BAD_GATEWAY: &[u8] =
            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (url, seen) = serve(vec![BAD_GATEWAY; 5]);
        assert!(local_fetcher(true).scrape_body(&url).await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1);
        let (url, seen) = serve(vec![BAD_GATEWAY; 5]);
        assert!(with_retries(true, 200).scrape_body(&url).await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1 + MAX_SCRAPE_RETRIES as usize);

        let (url, seen) = serve(vec![
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        assert!(local_fetcher(true).scrape_body(&url).await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1);

        let (url, seen) = serve(vec![BAD_GATEWAY]);
        let err = local_fetcher(false).scrape_body(&url).await.unwrap_err();
        assert!(matches!(err, PirganoError::SsrfBlocked(_)), "{err}");
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn long_retry_after_stops_scrape_and_fetch_without_more_requests() {
        let (url, seen) = serve(vec![
            b"HTTP/1.1 429 Slow Down\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        let f = with_retries(true, 2);
        let err = f.scrape_body(&url).await.unwrap_err().to_string();
        assert!(err.contains("HTTP 429, retry after"), "{err}");
        let page = f
            .fetch_one(url.as_str(), FetchFormat::default(), None, false, true)
            .await;
        assert_eq!(page.status, FetchStatus::Blocked);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cached_pages_that_cannot_have_links_are_not_downloaded_again() {
        const TEXT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 11\r\nConnection: close\r\n\r\nplain words";
        const HTML: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 42\r\nConnection: close\r\n\r\n<main><p>words <a href=/x>next</a></main>\n";
        for (reply, downloads) in [(TEXT, 1), (HTML, 2)] {
            let (url, seen) = serve(vec![reply; 3]);
            let f = local_fetcher(true);
            for links in [false, true, true] {
                let page = f
                    .fetch_one(url.as_str(), FetchFormat::default(), None, links, false)
                    .await;
                assert_eq!(page.status, FetchStatus::Ok, "{:?}", page.error);
                assert_eq!(page.links.len(), usize::from(links && downloads == 2));
            }
            assert_eq!(seen.lock().unwrap().len(), downloads);
        }
    }

    /// Answer every request with `reply(request)` on loopback, one thread per connection.
    fn serve_with(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let reply = Arc::new(reply);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mut stream, reply) = (stream.unwrap(), reply.clone());
                std::thread::spawn(move || {
                    let mut request = Vec::new();
                    let mut byte = [0];
                    while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) > 0
                    {
                        request.push(byte[0]);
                    }
                    let _ = stream.write_all(reply(&String::from_utf8_lossy(&request)).as_bytes());
                });
            }
        });
        origin
    }

    fn html_reply(headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn an_abandoned_page_keeps_its_permit_until_the_extraction_ends() {
        // A PDF gives it back before the extraction starts.
        for (kind, free) in [("text/html", 0), ("application/pdf", 1)] {
            let origin = serve_with(move |_| {
                html_reply("", "<main><p>words</p></main>").replace("text/html", kind)
            });
            // The only blocking thread is busy, so the extraction cannot finish early.
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let mut cfg = PirganoConfig::default();
            cfg.fetch.allow_private_ips = true;
            cfg.fetch.max_concurrency = 1;
            let f = Fetcher::new(Arc::new(cfg), CacheStore::open_in_memory().unwrap()).unwrap();
            let (release, blocked) = std::sync::mpsc::channel::<()>();
            runtime.spawn_blocking(move || blocked.recv());
            runtime.block_on(async {
                let reader = f.clone();
                let read = tokio::spawn(async move {
                    // An exempt read skips the cache, which needs the blocking thread too.
                    let opts = FetchOptions {
                        ignore_robots: true,
                        ..Default::default()
                    };
                    reader.fetch_one_with_options(&origin, &opts).await
                });
                tokio::time::sleep(Duration::from_millis(700)).await;
                assert!(!read.is_finished());
                read.abort();
                assert!(read.await.unwrap_err().is_cancelled());
                assert_eq!(f.semaphore.available_permits(), free, "{kind}");
                release.send(()).unwrap();
                let returned = tokio::time::timeout(Duration::from_secs(10), f.semaphore.acquire());
                drop(returned.await.expect("permit returned").unwrap());
            });
        }
    }

    #[test]
    fn a_panicking_extraction_is_one_unreadable_page() {
        let page = contained("https://example.org/", || -> u8 {
            panic!("unexpected markup")
        });
        assert_eq!(page, None);
    }

    #[tokio::test]
    async fn linked_reads_finish_with_a_single_permit() {
        let origin = serve_with(|request| {
            let body = if request.starts_with("GET /one ") || request.starts_with("GET /two ") {
                format!(
                    "<main><p>{}</p></main>",
                    "opening hours of the museum ".repeat(20)
                )
            } else {
                format!(
                    "<main><p>{}</p><a href=/one>museum opening hours</a> <a href=/two>museum visit</a></main>",
                    "museum words ".repeat(40)
                )
            };
            html_reply("", &body)
        });
        let mut cfg = PirganoConfig::default();
        cfg.fetch.allow_private_ips = true;
        cfg.fetch.max_concurrency = 1;
        let f = Fetcher::new(Arc::new(cfg), CacheStore::open_in_memory().unwrap()).unwrap();
        for places in [false, true] {
            let opts = FetchOptions {
                follow_links: if places { 0 } else { 2 },
                follow_place_links: places,
                ignore_robots: true,
                ..Default::default()
            };
            let root = format!("{origin}/");
            let read = f.fetch_one_with_options(&root, &opts);
            let page = tokio::time::timeout(Duration::from_secs(20), read)
                .await
                .expect("nested reads must not wait for their parent");
            assert_eq!(page.status, FetchStatus::Ok, "{:?}", page.error);
            assert!(!page.subpages_fetched.is_empty());
            assert_eq!(f.semaphore.available_permits(), 1);
        }
    }

    #[tokio::test]
    async fn a_page_cached_without_links_is_not_revalidated_when_they_are_needed() {
        let origin = serve_with(|request| {
            let request = request.to_ascii_lowercase();
            if request.starts_with("get /robots.txt") {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
            } else if request.contains("if-none-match") || request.contains("if-modified-since") {
                "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".into()
            } else {
                html_reply(
                    "ETag: \"v1\"\r\nLast-Modified: Tue, 01 Dec 2026 10:00:00 GMT\r\n",
                    "<main><p>words <a href=/x>next</a></main>",
                )
            }
        });
        let url = format!("{origin}/list");
        let f = local_fetcher(true);
        let read = |links, refresh| f.fetch_one(&url, FetchFormat::default(), None, links, refresh);
        assert_eq!(read(false, false).await.status, FetchStatus::Ok);
        // Without links to look for, the copy is still worth revalidating.
        assert_eq!(read(false, true).await.status, FetchStatus::NotModified);
        let page = read(true, false).await;
        assert_eq!((page.status, page.links.len()), (FetchStatus::Ok, 1));
        let page = read(true, true).await;
        assert_eq!(
            (page.status, page.links.len()),
            (FetchStatus::NotModified, 1)
        );
    }

    #[tokio::test]
    async fn a_page_without_links_is_downloaded_once_to_know_it() {
        let downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = downloads.clone();
        let origin = serve_with(move |request| {
            let request = request.to_ascii_lowercase();
            if request.starts_with("get /robots.txt") {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
            } else if request.contains("if-none-match") {
                "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".into()
            } else {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                html_reply("ETag: \"v1\"\r\n", "<main><p>words alone</main>")
            }
        });
        let url = format!("{origin}/list");
        let f = local_fetcher(true);
        // (links, refresh) and the downloads made so far.
        for (links, refresh, expected, status) in [
            (false, false, 1, FetchStatus::Ok),
            (true, false, 2, FetchStatus::Ok),
            (true, false, 2, FetchStatus::Ok),
            (true, true, 2, FetchStatus::NotModified),
            (false, true, 2, FetchStatus::NotModified),
            // A revalidation keeps what the first read found out.
            (true, false, 2, FetchStatus::NotModified),
        ] {
            let page = f.fetch_one(&url, FetchFormat::default(), None, links, refresh);
            let page = page.await;
            assert_eq!(page.status, status, "{:?}", page.error);
            assert!(page.links.is_empty());
            let made = downloads.load(std::sync::atomic::Ordering::Relaxed);
            assert_eq!(made, expected, "links {links}, refresh {refresh}");
        }
    }

    #[test]
    fn decodes_declared_and_legacy_charsets() {
        let latin = |head: &str| [head.as_bytes(), b"Espa\xf1a"].concat();
        for (head, content_type) in [
            ("", "text/html; charset=\"windows-1252\""),
            ("<meta charset=iso-8859-1>", "text/html"),
            (
                "<!-- <meta charset=utf-8> --><META content='text/html; charset=latin1' http-equiv=Content-Type>",
                "",
            ),
            (
                "<div title='>'><meta data-x='a>b' charset='ISO-8859-15'>",
                "text/html",
            ),
            ("", "text/html"),
        ] {
            let body = latin(head);
            let text = decode_text(&body, content_type);
            assert!(text.ends_with("España"), "{head} {content_type}: {text}");
        }
        // The header wins over meta, and a BOM wins over both.
        let utf8 = "<meta charset=latin1>España";
        assert_eq!(
            decode_text(utf8.as_bytes(), "text/html; charset=utf-8"),
            utf8
        );
        assert_eq!(
            decode_text(b"\xef\xbb\xbfa\xc3\xb1o", "text/html; charset=latin1"),
            "año"
        );
        // One stray byte does not demote undeclared UTF-8.
        assert!(decode_text(b"a\xc3\xb1o c\xc3\xb3mo \xff", "text/html").starts_with("año cómo"));
        assert_eq!(
            text_to_utf8(b"%PDF-\xff".to_vec(), "text/html", ""),
            b"%PDF-\xff"
        );
        assert_eq!(
            text_to_utf8(b"\n%PDF-\xff".to_vec(), "", "http://e.org/a.pdf"),
            b"%PDF-\xff"
        );
        assert_eq!(
            text_to_utf8(vec![0xff], "application/octet-stream", ""),
            [0xff]
        );
    }

    #[test]
    fn clean_shortcuts_map_arxiv_and_github() {
        let arxiv_abs = Url::parse("https://arxiv.org/abs/2408.13687v1").unwrap();
        assert_eq!(
            suggest_clean_shortcut(&arxiv_abs).as_deref(),
            Some("https://arxiv.org/html/2408.13687v1")
        );

        let arxiv_pdf = Url::parse("https://arxiv.org/pdf/2408.13687.pdf").unwrap();
        assert_eq!(
            suggest_clean_shortcut(&arxiv_pdf).as_deref(),
            Some("https://arxiv.org/html/2408.13687")
        );

        let gh = Url::parse("https://github.com/modelcontextprotocol/rust-sdk").unwrap();
        assert_eq!(
            suggest_clean_shortcut(&gh).as_deref(),
            Some("https://raw.githubusercontent.com/modelcontextprotocol/rust-sdk/HEAD/README.md")
        );

        let gh_issue =
            Url::parse("https://github.com/modelcontextprotocol/rust-sdk/issues/1203").unwrap();
        assert!(suggest_clean_shortcut(&gh_issue).is_none());
    }

    #[test]
    fn detects_wikipedia_article_urls_for_api_shortcut() {
        let ja = Url::parse("https://ja.wikipedia.org/wiki/%E6%A2%85%E5%AE%AE%E5%A4%A7%E7%A4%BE")
            .unwrap();
        assert_eq!(
            parse_wikipedia_article_url(&ja),
            Some(("ja".into(), "%E6%A2%85%E5%AE%AE%E5%A4%A7%E7%A4%BE".into()))
        );
        let edit = Url::parse("https://en.wikipedia.org/wiki/Foo?action=edit").unwrap();
        assert!(parse_wikipedia_article_url(&edit).is_none());
        let special = Url::parse("https://en.wikipedia.org/wiki/Special:Search").unwrap();
        assert!(parse_wikipedia_article_url(&special).is_none());
    }

    #[test]
    fn parses_bluesky_post_and_map_redirect_urls() {
        let bsky =
            Url::parse("https://bsky.app/profile/chai-ott.bsky.social/post/3m7abc123").unwrap();
        assert_eq!(
            parse_bluesky_post_url(&bsky),
            Some(("chai-ott.bsky.social".into(), "3m7abc123".into()))
        );

        let gmaps = "https://www.google.com/maps/place/Johnny's+Karaage+Bar+Restaurant+Shinsekai,+1+Chome-4-6+Ebisuhigashi,+Naniwa+Ward,+Osaka,+556-0002,+Japan/@34.649638,135.503824,17z/data=!4m2";
        let (name, addr, coords) = parse_map_redirect_url(gmaps).unwrap();
        assert_eq!(name, "Johnny's Karaage Bar Restaurant Shinsekai");
        assert_eq!(
            addr.as_deref(),
            Some("1 Chome-4-6 Ebisuhigashi, Naniwa Ward, Osaka, 556-0002, Japan")
        );
        assert_eq!(coords, Some((34.649638, 135.503824)));
    }

    #[test]
    fn filters_blocked_and_garbage_subpages_without_dropping_real_content() {
        let make_page = |title: Option<&str>, content: &str, engine: Option<&str>| FetchedPage {
            url: "https://example.com".into(),
            final_url: "https://example.com".into(),
            domain: "example.com".into(),
            status: FetchStatus::Ok,
            http_status: Some(200),
            extraction_quality: 1.0,
            title: title.map(String::from),
            author: None,
            published_at: None,
            language: Some("en".into()),
            page_type: None,
            content: content.into(),
            token_count: 50,
            latency_ms: 10,
            cached: false,
            links: Vec::new(),
            images: Vec::new(),
            opening_hours_hints: Vec::new(),
            subpages_fetched: Vec::new(),
            content_sources: Vec::new(),
            focus_matched: None,
            render_engine: engine.map(String::from),
            structured_data: Vec::new(),
            versions: Vec::new(),
            error: None,
            source_trust: SourceTrust::UntrustedWeb,
        };

        // Cloudflare challenge -> dropped
        let cf = make_page(
            Some("Just a moment..."),
            "Checking your browser before accessing example.com. Enable JavaScript and cookies to continue.",
            None,
        );
        assert!(is_garbage_or_blocked_subpage(&cf));

        // Soft-404 -> dropped
        let soft_404 = make_page(
            Some("404 Not Found"),
            "Sorry, the page you were looking for could not be found on this server. Error 404 — return to homepage.",
            None,
        );
        assert!(is_garbage_or_blocked_subpage(&soft_404));

        // Short cookie wall -> dropped
        let cookie_wall = make_page(
            Some("Privacy Notice"),
            "We value your privacy. Please accept all cookies to view this site and manage your ad preferences.",
            None,
        );
        assert!(is_garbage_or_blocked_subpage(&cookie_wall));

        // Map redirect metadata shortcut -> ALWAYS kept
        let map_ok = make_page(
            Some("Johnny's Karaage Bar"),
            "# Johnny's Karaage Bar\n- Address: Osaka",
            Some("map_url_parser"),
        );
        assert!(!is_garbage_or_blocked_subpage(&map_ok));

        // Long real article mentioning captcha/cookies -> NEVER dropped
        let long_article = make_page(
            Some("How Modern Web Security Works"),
            &format!(
                "Modern websites use CAPTCHA systems and cookies for session security. {}",
                "This is substantive journalistic prose about web architecture and authentication. ".repeat(40)
            ),
            None,
        );
        assert!(!is_garbage_or_blocked_subpage(&long_article));
    }
}
