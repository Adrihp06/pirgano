use crate::cache::CacheStore;
use crate::extract::{
    extract_html_full, extract_jsonld_by_schema, extract_links_from_html, extract_pdf_bytes,
    extract_plain_or_json, rank_outgoing_links, rank_place_subpage_links,
};
use crate::robots::{RobotsCache, RobotsRules};
use crate::ssrf::SsrfGuard;
use chrono::Utc;
use futures::stream::{self, StreamExt};
use governor::{Quota, RateLimiter};
use krill_core::tokens::{detect_language, estimate_tokens, truncate_to_tokens};
use krill_core::url_norm::{extract_domain, normalize_url};
use krill_core::{
    FetchFormat, FetchRequest, FetchResponse, FetchStatus, FetchedPage, KrillConfig, KrillError,
    MapRequest, MapResponse, PageImage, Result, SourceTrust,
};
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::redirect::Policy;
use std::collections::HashSet;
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
        }
    }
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
        };
        let pages = stream::iter(req.urls.clone())
            .map(|url| {
                let opts = opts.clone();
                async move { self.fetch_one_with_options(&url, &opts).await }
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

    async fn fetch_one_with_options_inner(&self, raw_url: &str, opts: &FetchOptions) -> FetchedPage {
        let start = Instant::now();
        let canonical = normalize_url(raw_url).unwrap_or_else(|| raw_url.to_string());
        let domain = extract_domain(&canonical);
        let has_selector = opts.selector.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_schema = !opts.extract_schema.is_empty();
        let has_follow_links = opts.follow_links > 0;

        // 1. Check L1/L2 cache (skip cache hit when custom CSS selector, schema extraction, or 1-hop link crawl requested)
        let cached_entry = if has_selector || opts.follow_place_links || has_schema || has_follow_links {
            None
        } else {
            self.cache.get_page(&canonical).await
        };
        let now = Utc::now().timestamp();
        if !opts.force_refresh {
            if let Some(entry) = &cached_entry {
                if entry.expires_at > now && (!opts.extract_links || !entry.page.links.is_empty()) {
                    metrics::counter!("krill_fetch_cache_hits_total").increment(1);
                    let mut page = entry.page.clone();
                    page.cached = true;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                    if let Some(limit) = opts.max_tokens {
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

        // 2a. Wikipedia clean Action API shortcut (avoids heavy HTML tables/infoboxes/citations)
        if !has_selector {
            if let Some(mut wiki_page) = self
                .try_fetch_wikipedia_api(&parsed, raw_url, opts, start)
                .await
            {
                // Release concurrency permit before any 1-hop hyperlink fetches
                drop(_permit);

                // Follow high-signal external links / sibling language articles when requested
                // OR automatically when `follow_place_links` encounters a short Wikipedia stub!
                let auto_stub_follow =
                    opts.follow_place_links && wiki_page.content.len() < 450 && !wiki_page.links.is_empty();
                let effective_follow = if opts.follow_links > 0 {
                    opts.follow_links.min(5)
                } else if auto_stub_follow {
                    2
                } else {
                    0
                };
                if effective_follow > 0 {
                    let final_u = wiki_page.final_url.clone();
                    self.enrich_with_followed_links(&mut wiki_page, None, &final_u, opts, effective_follow, true)
                        .await;
                    wiki_page.latency_ms = start.elapsed().as_millis() as u64;
                } else {
                    self.cache
                        .put_page(&canonical, &wiki_page, None, None, self.cfg.fetch.cache_ttl_secs)
                        .await;
                }
                if let Some(limit) = opts.max_tokens {
                    wiki_page.content = truncate_to_tokens(&wiki_page.content, limit);
                    wiki_page.token_count = estimate_tokens(&wiki_page.content);
                }
                return wiki_page;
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
                    }) = self.safe_http_get(&sc_parsed, None, None, None).await
                    {
                        if status_code < 400 && !body_bytes.is_empty() {
                            let extracted = extract_response_bytes(
                                &body_bytes,
                                &content_type,
                                &final_url,
                                opts.format,
                                opts.extract_links,
                                opts.extract_images,
                                None,
                            )
                            .await;
                            if extracted.status == FetchStatus::Ok && extracted.content.len() >= 120 {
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
                                    render_engine: Some("http".to_string()),
                                    structured_data: Vec::new(),
                                    error: None,
                                    source_trust: SourceTrust::UntrustedWeb,
                                };
                                self.cache
                                    .put_page(
                                        &canonical,
                                        &page,
                                        new_etag,
                                        new_last_mod,
                                        self.cfg.fetch.cache_ttl_secs,
                                    )
                                    .await;
                                if let Some(limit) = opts.max_tokens {
                                    page.content = truncate_to_tokens(&page.content, limit);
                                    page.token_count = estimate_tokens(&page.content);
                                }
                                return page;
                            }
                        }
                    }
                }
            }
        }

        // 3. robots.txt check (always on for automated crawls; opt-out only for explicit user URLs)
        if self.cfg.fetch.respect_robots && !opts.ignore_robots && !self.check_robots(&parsed).await {
            metrics::counter!("krill_fetch_robots_blocked_total").increment(1);
            return error_page(
                raw_url,
                &domain,
                FetchStatus::RobotsDisallowed,
                "disallowed by robots.txt",
                start,
            );
        }

        // 4. Per-domain politeness rate limit
        self.limiter.until_key_ready(&domain).await;

        let etag = cached_entry.as_ref().and_then(|c| c.etag.clone());
        let last_mod = cached_entry.as_ref().and_then(|c| c.last_modified.clone());

        // 5. Safe SSRF-checked fetch with manual redirect revalidation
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
                    if let Some(limit) = opts.max_tokens {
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
                body_bytes,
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
                        images: Vec::new(),
                        opening_hours_hints: Vec::new(),
                        subpages_fetched: Vec::new(),
                        render_engine: Some("http".to_string()),
                        structured_data: Vec::new(),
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

                let mut extracted = extract_response_bytes(
                    &body_bytes,
                    &content_type,
                    &final_url,
                    opts.format,
                    opts.extract_links,
                    opts.extract_images,
                    opts.selector.as_deref(),
                )
                .await;

                if extracted.status == FetchStatus::UnsupportedContentType {
                    return error_page(
                        raw_url,
                        &final_domain,
                        FetchStatus::UnsupportedContentType,
                        &format!("unsupported content-type: {content_type}"),
                        start,
                    );
                }

                let mut render_engine = "http".to_string();
                let ct_lower = content_type.to_ascii_lowercase();
                let is_html =
                    ct_lower.contains("html") || ct_lower.contains("xhtml") || ct_lower.is_empty();
                let mut html_for_subpages = if is_html {
                    Some(String::from_utf8_lossy(&body_bytes).into_owned())
                } else {
                    None
                };

                // 6. Optional HTTP -> Playwright waterfall fallback ONLY on empty JS/SPA shells
                if is_html
                    && opts.js_fallback
                    && (extracted.status == FetchStatus::JsRequired || extracted.content.len() < 120)
                {
                    if let Some(pw_html) = self.try_playwright_render(&final_url).await {
                        let pw_doc = extract_html_full(
                            &pw_html,
                            &final_url,
                            opts.format,
                            opts.extract_links,
                            opts.extract_images,
                            opts.selector.as_deref(),
                        );
                        if pw_doc.content.len() > extracted.content.len() {
                            extracted = pw_doc;
                            render_engine = "playwright".to_string();
                            html_for_subpages = Some(pw_html);
                        }
                    }
                }

                let structured_data = if has_schema {
                    html_for_subpages
                        .as_deref()
                        .map(|h| extract_jsonld_by_schema(h, &opts.extract_schema))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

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
                    render_engine: Some(render_engine),
                    structured_data,
                    error: None,
                    source_trust: SourceTrust::UntrustedWeb,
                };

                // Release concurrency permit before 1-hop subpage fetches so subpages never deadlock
                drop(_permit);

                // 7. 1-hop place subpage crawl (hours/visit/access/about/contact)
                if opts.follow_place_links && page.status == FetchStatus::Ok {
                    if let Some(raw_html) = html_for_subpages.as_deref() {
                        self.enrich_with_place_subpages(&mut page, raw_html, &final_url, opts)
                            .await;
                        page.latency_ms = start.elapsed().as_millis() as u64;
                    }
                }

                // 7b. General 1-hop query-guided hyperlink navigation (`follow_links > 0`)
                if opts.follow_links > 0 && page.status == FetchStatus::Ok {
                    let is_wiki_or_commons = page.domain.ends_with("wikipedia.org")
                        || page.domain.ends_with("wikimedia.org")
                        || page.domain.ends_with("wikivoyage.org");
                    let allow_ext = opts.follow_external_links || is_wiki_or_commons;
                    self.enrich_with_followed_links(
                        &mut page,
                        html_for_subpages.as_deref(),
                        &final_url,
                        opts,
                        opts.follow_links.min(5),
                        allow_ext,
                    )
                    .await;
                    page.latency_ms = start.elapsed().as_millis() as u64;
                }

                if page.status == FetchStatus::Ok
                    && !has_selector
                    && !opts.follow_place_links
                    && !has_schema
                    && !has_follow_links
                {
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

                if let Some(limit) = opts.max_tokens {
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
        let parsed = Url::parse(raw_url).map_err(|e| KrillError::InvalidUrl(e.to_string()))?;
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
        self.limiter.until_key_ready(&domain).await;

        let SafeHttpResponse::Body {
            status_code,
            body_bytes,
            ..
        } = self.safe_http_get(&parsed_api, None, None, None).await.ok()?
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

        let mut images = Vec::new();
        if opts.extract_images {
            if let Some(orig) = page_obj.get("original") {
                if let Some(src) = orig.get("source").and_then(|v| v.as_str()) {
                    images.push(PageImage {
                        url: src.to_string(),
                        alt: title.clone(),
                        source: "wikipedia".to_string(),
                        width: orig.get("width").and_then(|v| v.as_u64()).map(|n| n as u32),
                        height: orig.get("height").and_then(|v| v.as_u64()).map(|n| n as u32),
                    });
                }
            }
        }

        let mut wiki_links: Vec<krill_core::ExtractedLink> = Vec::new();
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
                    wiki_links.push(krill_core::ExtractedLink {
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
                        wiki_links.push(krill_core::ExtractedLink {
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
            render_engine: Some("wikipedia_api".to_string()),
            structured_data: Vec::new(),
            error: None,
            source_trust: SourceTrust::UntrustedWeb,
        })
    }

    /// Optional Playwright renderer fallback (`KRILL_PLAYWRIGHT_URL`), invoked ONLY when static HTTP
    /// returns an empty JS/SPA shell. Expects a local service accepting `POST {url, block_media}`
    /// and returning JSON `{"html": "..."}` / `{"content": "..."}` or raw HTML.
    async fn try_playwright_render(&self, target_url: &str) -> Option<String> {
        let endpoint = self.cfg.fetch.playwright_url.as_deref()?.trim();
        if endpoint.is_empty() {
            return None;
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(10_000))
            .user_agent(&self.cfg.general.user_agent)
            .build()
            .ok()?;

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
        raw_html: &str,
        base_url: &str,
        opts: &FetchOptions,
    ) {
        let sub_urls = rank_place_subpage_links(raw_html, base_url, 3);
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
            ignore_robots: opts.ignore_robots,
            extract_schema: Vec::new(),
        };

        let sub_pages: Vec<FetchedPage> = stream::iter(sub_urls)
            .map(|u| {
                let sub_opts = sub_opts.clone();
                async move { self.fetch_one_with_options(&u, &sub_opts).await }
            })
            .buffer_unordered(3)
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
                page.content.push_str(&format!(
                    "\n\n---\n### {sub_title} ({})\n{}",
                    sp.final_url,
                    sp.content.trim()
                ));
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
        raw_html: Option<&str>,
        base_url: &str,
        opts: &FetchOptions,
        max_follow: usize,
        allow_external: bool,
    ) {
        let extracted_owned;
        let candidate_links: &[krill_core::ExtractedLink] = if !page.links.is_empty() {
            &page.links
        } else if let Some(html) = raw_html {
            extracted_owned = extract_links_from_html(html, base_url);
            &extracted_owned
        } else {
            return;
        };

        let query_ctx = opts
            .focus_query
            .as_deref()
            .or(page.title.as_deref());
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
            focus_query: None,
            js_fallback: opts.js_fallback,
            force_refresh: opts.force_refresh,
            ignore_robots: opts.ignore_robots,
            extract_schema: Vec::new(),
        };

        let hop_pages: Vec<FetchedPage> = stream::iter(target_urls)
            .map(|u| {
                let hop_opts = hop_opts.clone();
                async move { self.fetch_one_with_options(&u, &hop_opts).await }
            })
            .buffer_unordered(3)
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
            if !page.subpages_fetched.contains(&sp.final_url) {
                page.subpages_fetched.push(sp.final_url.clone());
            }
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
                page.content.push_str(&format!(
                    "\n\n---\n### Linked Source: {sub_title} ({})\n{}",
                    sp.final_url,
                    sp.content.trim()
                ));
            }
        }
        page.token_count = estimate_tokens(&page.content);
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
        let rules = match tokio::time::timeout(
            Duration::from_millis(2_500),
            self.fetch_raw_text(&robots_url),
        )
        .await
        {
            Ok(Ok(Some(body))) => RobotsRules::parse(&body, "krill"),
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

            return Ok(SafeHttpResponse::Body {
                final_url: current.to_string(),
                status_code: status.as_u16(),
                content_type,
                body_bytes: buf,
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
        body_bytes: Vec<u8>,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

async fn extract_response_bytes(
    body_bytes: &[u8],
    content_type: &str,
    final_url: &str,
    format: FetchFormat,
    extract_links: bool,
    extract_images: bool,
    selector: Option<&str>,
) -> crate::extract::ExtractedDocument {
    let ct_lower = content_type.to_ascii_lowercase();
    let is_pdf = ct_lower.contains("application/pdf")
        || body_bytes.starts_with(b"%PDF-")
        || final_url.to_ascii_lowercase().ends_with(".pdf");

    if is_pdf {
        let bytes = body_bytes.to_vec();
        let url_owned = final_url.to_string();
        return tokio::task::spawn_blocking(move || extract_pdf_bytes(&bytes, &url_owned))
            .await
            .unwrap_or_else(|_| crate::extract::ExtractedDocument {
                status: FetchStatus::Error,
                title: None,
                author: None,
                published_at: None,
                language: None,
                page_type: Some("pdf".into()),
                extraction_quality: 0.0,
                content: String::new(),
                token_count: 0,
                links: Vec::new(),
                images: Vec::new(),
                opening_hours_hints: Vec::new(),
            });
    }

    let body = String::from_utf8_lossy(body_bytes);
    if ct_lower.contains("text/markdown") {
        return extract_plain_or_json(&body, "text/markdown", final_url);
    }
    if ct_lower.contains("html") || ct_lower.contains("xhtml") || ct_lower.is_empty() {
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

    crate::extract::ExtractedDocument {
        status: FetchStatus::UnsupportedContentType,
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
        render_engine: None,
        structured_data: Vec::new(),
        error: Some(msg.to_string()),
        source_trust: SourceTrust::UntrustedWeb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let gh_issue = Url::parse("https://github.com/modelcontextprotocol/rust-sdk/issues/1203").unwrap();
        assert!(suggest_clean_shortcut(&gh_issue).is_none());
    }

    #[test]
    fn detects_wikipedia_article_urls_for_api_shortcut() {
        let ja = Url::parse("https://ja.wikipedia.org/wiki/%E6%A2%85%E5%AE%AE%E5%A4%A7%E7%A4%BE").unwrap();
        assert_eq!(
            parse_wikipedia_article_url(&ja),
            Some(("ja".into(), "%E6%A2%85%E5%AE%AE%E5%A4%A7%E7%A4%BE".into()))
        );
        let edit = Url::parse("https://en.wikipedia.org/wiki/Foo?action=edit").unwrap();
        assert!(parse_wikipedia_article_url(&edit).is_none());
        let special = Url::parse("https://en.wikipedia.org/wiki/Special:Search").unwrap();
        assert!(parse_wikipedia_article_url(&special).is_none());
    }
}
