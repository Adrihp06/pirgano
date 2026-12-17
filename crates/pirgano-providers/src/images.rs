use crate::providers::budget::RequestBudget;
#[cfg(feature = "web-images")]
use crate::providers::web_images::{EngineKind, POOL_SOURCE, WebImages, configured_engines};
use crate::query_utils::clean_query;
use futures::stream::{FuturesOrdered, StreamExt};
use pirgano_core::url_norm::normalize_url;
use pirgano_core::{
    ImageHit, ImageLicense, ImageOrientation, ImageSearchRequest, ImageSearchResponse, MediaType,
    PirganoConfig, PirganoError, ProviderStat, Result, SourceTrust,
};
use pirgano_fetch::{CacheStore, Fetcher};
use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SPACE_SCIENCE_HINTS: &[&str] = &[
    "nasa",
    "space",
    "espacio",
    "nebula",
    "galaxy",
    "galaxia",
    "planet",
    "planeta",
    "mars",
    "marte",
    "moon",
    "luna",
    "earth",
    "tierra",
    "solar",
    "telescope",
    "telescopio",
    "jwst",
    "hubble",
    "apollo",
    "astronaut",
    "satellite",
    "eclipse",
    "cosmos",
    "jupiter",
    "saturn",
    "comet",
    "asteroid",
];

struct ImageService {
    url: String,
    budget: RequestBudget,
}

impl ImageService {
    async fn read(&self, request: RequestBuilder) -> Result<Vec<u8>> {
        let response = self.budget.send(request, true).await?;
        self.budget.body(response, 4 * 1024 * 1024).await
    }
}

fn invalid_response(provider: &str) -> PirganoError {
    PirganoError::Provider {
        provider: provider.into(),
        message: "invalid image search response".into(),
    }
}

#[derive(Clone)]
pub struct ImageSearchEngine {
    cfg: Arc<PirganoConfig>,
    client: Client,
    cache: CacheStore,
    services: Arc<HashMap<&'static str, ImageService>>,
    #[cfg(feature = "web-images")]
    web_images: WebImages,
}

impl ImageSearchEngine {
    pub fn new(cfg: Arc<PirganoConfig>, cache: CacheStore) -> Result<Self> {
        Self::build(cfg, cache, None)
    }

    /// Build the image engine sharing an existing fetcher for guarded media downloads.
    pub fn new_with_fetcher(
        cfg: Arc<PirganoConfig>,
        cache: CacheStore,
        fetcher: Fetcher,
    ) -> Result<Self> {
        Self::build(cfg, cache, Some(fetcher))
    }

    fn build(cfg: Arc<PirganoConfig>, cache: CacheStore, fetcher: Option<Fetcher>) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_millis(
                cfg.search.provider_timeout_ms.saturating_add(2_000),
            ))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .user_agent(&cfg.general.user_agent)
            .build()
            .map_err(|e| PirganoError::Http(format!("image http client: {e}")))?;

        let services = [
            ("openverse", "https://api.openverse.org/v1/images/"),
            (
                "wikimedia_commons",
                "https://commons.wikimedia.org/w/api.php",
            ),
            ("nasa", "https://images-api.nasa.gov/search"),
        ]
        .into_iter()
        .map(|(name, url)| {
            (
                name,
                ImageService {
                    url: url.into(),
                    budget: RequestBudget::new(name),
                },
            )
        })
        .collect();
        #[cfg(feature = "web-images")]
        let web_images = {
            let fetcher = match fetcher {
                Some(fetcher) => fetcher,
                None => Fetcher::new(cfg.clone(), cache.clone())?,
            };
            WebImages::new(cache.clone(), fetcher, &cfg.providers.web_images.market)?
        };
        #[cfg(not(feature = "web-images"))]
        let _ = fetcher;
        Ok(Self {
            cfg,
            client,
            cache,
            services: Arc::new(services),
            #[cfg(feature = "web-images")]
            web_images,
        })
    }

    pub async fn search(&self, req: &ImageSearchRequest) -> ImageSearchResponse {
        let start = Instant::now();
        let trimmed = req.query.trim();
        if trimmed.is_empty() || req.max_results == 0 {
            return ImageSearchResponse {
                query: trimmed.to_owned(),
                total_returned: 0,
                images: Vec::new(),
                provider_stats: Vec::new(),
                latency_ms: 0,
                source_trust: SourceTrust::UntrustedWeb,
            };
        }

        let cache_key = build_cache_key(req, &self.cfg);
        let ttl = self.cfg.search.cache_ttl_secs;
        if ttl > 0
            && let Some(cached_json) = self.cache.get_kv(&cache_key).await
            && let Ok(mut cached) = serde_json::from_str::<ImageSearchResponse>(&cached_json)
        {
            cached.query = trimmed.to_owned();
            cached.latency_ms = start.elapsed().as_millis() as u64;
            metrics::counter!("pirgano_image_cache_hits_total").increment(1);
            return cached;
        }
        metrics::counter!("pirgano_image_cache_misses_total").increment(1);

        let web_images_default = cfg!(feature = "web-images")
            && self.cfg.providers.web_images.enabled
            && !req.commercial_only;
        let sources = select_sources(trimmed, &req.sources, web_images_default);
        let cleaned = clean_query(trimmed);
        let per_source = req.max_results.saturating_mul(2).clamp(8, 20);
        let timeout =
            Duration::from_millis(self.cfg.search.provider_timeout_ms.saturating_add(1_000));

        #[cfg(feature = "web-images")]
        let web_timeout = crate::providers::web_images::POOL_TIMEOUT + Duration::from_millis(500);
        #[cfg(not(feature = "web-images"))]
        let web_timeout = timeout;

        // All sources run concurrently. Resolve ties in the requested order.
        let mut futs = FuturesOrdered::new();
        for src in sources {
            let is_web = matches!(
                src.as_str(),
                "web_images" | "duckduckgo" | "bing" | "yandex"
            );
            let service = self.services.get(src.as_str());
            if !is_web && service.is_none() {
                continue;
            }
            let engine = self;
            let client = &self.client;
            let q = cleaned.clone();
            let web_query = trimmed.to_owned();
            let orientation = req.orientation;
            let commercial_only = req.commercial_only;
            let verify = req.verify;
            let subject = req.subject.clone();
            let source_timeout = if is_web { web_timeout } else { timeout };
            let timeout_provider = src.clone();
            futs.push_back(async move {
                let t0 = Instant::now();
                let res = tokio::time::timeout(source_timeout, async {
                    if is_web {
                        return engine
                            .search_web_source(
                                &src,
                                &web_query,
                                verify,
                                subject.as_deref(),
                                commercial_only,
                            )
                            .await;
                    }
                    let started = Instant::now();
                    let Some(service) = service else {
                        return (
                            Vec::new(),
                            vec![ProviderStat {
                                provider: src,
                                status: "error".into(),
                                hits: 0,
                                latency_ms: 0,
                                error: Some("unknown image source".into()),
                                served_by: Vec::new(),
                            }],
                        );
                    };
                    let outcome = match src.as_str() {
                        "openverse" => {
                            search_openverse(
                                service,
                                client,
                                &q,
                                per_source,
                                orientation,
                                commercial_only,
                            )
                            .await
                        }
                        "wikimedia_commons" => {
                            search_wikimedia_commons(service, client, &q, per_source).await
                        }
                        "nasa" => search_nasa(service, client, &q, per_source).await,
                        _ => Ok(Vec::new()),
                    };
                    let elapsed = started.elapsed().as_millis() as u64;
                    match outcome {
                        Ok(hits) => {
                            let count = hits.len();
                            (
                                hits,
                                vec![ProviderStat {
                                    provider: src,
                                    status: "ok".into(),
                                    hits: count,
                                    latency_ms: elapsed,
                                    error: None,
                                    served_by: Vec::new(),
                                }],
                            )
                        }
                        Err(e) => {
                            let status = if matches!(
                                &e,
                                PirganoError::Provider { message, .. }
                                    if message.starts_with("paced:")
                            ) {
                                "paced"
                            } else {
                                "error"
                            };
                            (
                                Vec::new(),
                                vec![ProviderStat {
                                    provider: src,
                                    status: status.into(),
                                    hits: 0,
                                    latency_ms: elapsed,
                                    error: Some(e.to_string()),
                                    served_by: Vec::new(),
                                }],
                            )
                        }
                    }
                })
                .await;
                let elapsed = t0.elapsed().as_millis() as u64;
                match res {
                    Ok(pair) => pair,
                    Err(_) => (
                        Vec::new(),
                        vec![ProviderStat {
                            provider: timeout_provider,
                            status: "timeout".into(),
                            hits: 0,
                            latency_ms: elapsed,
                            error: Some("provider timeout".into()),
                            served_by: Vec::new(),
                        }],
                    ),
                }
            });
        }

        let mut all_hits: Vec<ImageHit> = Vec::new();
        let mut provider_stats: Vec<ProviderStat> = Vec::new();
        while let Some((hits, mut stats)) = futs.next().await {
            provider_stats.append(&mut stats);
            all_hits.extend(hits);
        }

        // Deduplicate & apply strict typed filters
        let mut seen = HashSet::new();
        let mut filtered: Vec<(String, ImageHit)> = Vec::new();
        let restricted = all_hits
            .iter()
            .filter(|hit| hit.license.code.starts_with("cc-by-nc"))
            .filter_map(|hit| normalize_url(&hit.url))
            .collect::<HashSet<_>>();
        let allowed_mimes: HashSet<String> = req
            .mime_types
            .iter()
            .map(|m| m.trim().to_ascii_lowercase())
            .collect();

        for mut hit in all_hits {
            if !web_url(&hit.url) {
                continue;
            }
            let Some(canon) = normalize_url(&hit.url) else {
                continue;
            };
            // Multiple aggregators can return conflicting metadata for an
            // identical asset. Never suppress a reported NC restriction.
            if hit.license.commercial_ok && restricted.contains(&canon) {
                hit.license.commercial_ok = false;
                hit.license.code = "conflicting".to_string();
                hit.license.attribution_required = true;
            }
            if (req.commercial_only && !hit.license.commercial_ok)
                || req.orientation.is_some_and(|wanted| {
                    wanted != ImageOrientation::Unknown && wanted != hit.orientation
                })
                || hit.width.unwrap_or(0) < req.min_width.unwrap_or(0)
                || hit.height.unwrap_or(0) < req.min_height.unwrap_or(0)
                || (!allowed_mimes.is_empty()
                    && !allowed_mimes.contains(
                        &hit.mime_type
                            .as_deref()
                            .unwrap_or_default()
                            .to_ascii_lowercase(),
                    ))
            {
                continue;
            }
            hit.source_page_url = hit.source_page_url.filter(|u| web_url(u));
            hit.thumbnail_url = hit.thumbnail_url.filter(|u| web_url(u));
            filtered.push((canon, hit));
        }

        // Prefer raster images (jpeg/png/webp) with known dimensions and commercial-safe licenses
        filtered.sort_by(|(_, a), (_, b)| {
            let score = |h: &ImageHit| -> i32 {
                let mut s = 0;
                if h.width.is_some() && h.height.is_some() {
                    s += 4;
                }
                if h.width.unwrap_or(0) >= 800 {
                    s += 3;
                }
                if h.thumbnail_url.is_some() {
                    s += 2;
                }
                if h.license.commercial_ok {
                    s += 2;
                }
                if h.mime_type.as_deref() == Some("image/svg+xml") {
                    s -= 5;
                }
                s
            };
            score(b).cmp(&score(a))
        });

        // Apply typed filters and quality ranking before deduplication.
        let filtered: Vec<_> = filtered
            .into_iter()
            .filter_map(|(key, hit)| seen.insert(key).then_some(hit))
            .take(req.max_results.min(50))
            .collect();

        let resp = ImageSearchResponse {
            query: trimmed.to_string(),
            total_returned: filtered.len(),
            images: filtered,
            provider_stats,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        };

        if ttl > 0
            && !resp.images.is_empty()
            && resp.provider_stats.iter().all(|p| p.status == "ok")
            && let Ok(json) = serde_json::to_string(&resp)
        {
            self.cache.put_kv(&cache_key, &json, ttl).await;
        }

        resp
    }

    #[cfg(feature = "web-images")]
    async fn search_web_source(
        &self,
        src: &str,
        query: &str,
        verify: bool,
        subject: Option<&str>,
        commercial_only: bool,
    ) -> (Vec<ImageHit>, Vec<ProviderStat>) {
        let provider_label = if src == POOL_SOURCE { POOL_SOURCE } else { src };
        let refusal = |status: &str, error: &str| {
            vec![ProviderStat {
                provider: provider_label.to_owned(),
                status: status.to_owned(),
                hits: 0,
                latency_ms: 0,
                error: Some(error.to_owned()),
                served_by: Vec::new(),
            }]
        };
        if !self.cfg.providers.web_images.enabled {
            return (Vec::new(), refusal("disabled", WEB_IMAGES_DISABLED_ERROR));
        }
        if commercial_only {
            return (
                Vec::new(),
                refusal("skipped", WEB_IMAGES_COMMERCIAL_ONLY_ERROR),
            );
        }
        if src == POOL_SOURCE {
            let outcome = self
                .web_images
                .search_pool(
                    &self.cfg.providers.web_images.engines,
                    self.cfg.providers.web_images.rotate,
                    query,
                    verify,
                    subject,
                )
                .await;
            return (outcome.hits, outcome.stats);
        }
        let Some(engine) = EngineKind::from_name(src) else {
            return (Vec::new(), refusal("error", "unknown web image engine"));
        };
        if !configured_engines(&self.cfg.providers.web_images.engines).contains(&engine) {
            let error = format!(
                "image engine `{}` is not listed in [providers.web_images] engines",
                engine.name()
            );
            return (Vec::new(), refusal("skipped", &error));
        }
        let outcome = self
            .web_images
            .search_engine(engine, query, verify, subject)
            .await;
        (outcome.hits, outcome.stats)
    }

    #[cfg(not(feature = "web-images"))]
    async fn search_web_source(
        &self,
        src: &str,
        _query: &str,
        _verify: bool,
        _subject: Option<&str>,
        _commercial_only: bool,
    ) -> (Vec<ImageHit>, Vec<ProviderStat>) {
        let provider_label = if src == "web_images" {
            "web_images"
        } else {
            src
        };
        (
            Vec::new(),
            vec![ProviderStat {
                provider: provider_label.to_owned(),
                status: "unavailable".into(),
                hits: 0,
                latency_ms: 0,
                error: Some(WEB_IMAGES_UNAVAILABLE_ERROR.to_owned()),
                served_by: Vec::new(),
            }],
        )
    }
}

#[cfg(feature = "web-images")]
const WEB_IMAGES_DISABLED_ERROR: &str = "web image engines are disabled by default; enable them with `pirgano config enable web_images`, `[providers.web_images] enabled = true`, or PIRGANO_ENABLE_WEB_IMAGES=1";
#[cfg(not(feature = "web-images"))]
const WEB_IMAGES_UNAVAILABLE_ERROR: &str = "this build was compiled without the `web-images` Cargo feature; rebuild with `--features web-images` (included in default features) to use web image engines";
#[cfg(feature = "web-images")]
const WEB_IMAGES_COMMERCIAL_ONLY_ERROR: &str = "web image engines return only unknown-rights links and have no license metadata, so they are not run with commercial_only; clear commercial_only or use a licensed source";

fn select_sources(query: &str, explicit: &[String], web_images_default: bool) -> Vec<String> {
    if !explicit.is_empty() {
        let mut seen = HashSet::new();
        return explicit
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| {
                matches!(
                    s.as_str(),
                    "openverse"
                        | "wikimedia_commons"
                        | "nasa"
                        | "web_images"
                        | "duckduckgo"
                        | "bing"
                        | "yandex"
                )
            })
            .filter(|s| seen.insert(s.clone()))
            .collect();
    }
    let mut out = vec!["openverse".to_string(), "wikimedia_commons".to_string()];
    let lower = query.to_ascii_lowercase();
    if lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|term| SPACE_SCIENCE_HINTS.contains(&term))
    {
        out.push("nasa".to_string());
    }
    if web_images_default {
        out.push("web_images".to_string());
    }
    out
}

fn build_cache_key(req: &ImageSearchRequest, cfg: &PirganoConfig) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "{}|{}|{:?}|{:?}|{:?}|{}|{:?}|{:?}|{}|{:?}|{}|{}|{}|{:?}|{:?}",
        req.query.trim().to_ascii_lowercase(),
        req.max_results,
        req.orientation,
        req.min_width,
        req.min_height,
        req.commercial_only,
        req.mime_types,
        req.sources,
        cfg.providers.web_images.enabled,
        cfg.providers.web_images.engines,
        cfg.providers.web_images.rotate,
        cfg.providers.web_images.market,
        cfg!(feature = "web-images"),
        req.verify,
        req.subject,
    ));
    format!("images:v2:{}", hex::encode(hasher.finalize()))
}

// ---------------------------------------------------------------------------
// Openverse (800M+ Creative Commons & Public Domain images, keyless)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct OpenverseResp {
    #[serde(default)]
    results: Vec<OpenverseItem>,
}

#[derive(Deserialize)]
struct OpenverseItem {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    thumbnail: Option<String>,
    #[serde(default)]
    foreign_landing_url: Option<String>,
    #[serde(default)]
    creator: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    license_url: Option<String>,
    #[serde(default)]
    attribution: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    filesize: Option<u64>,
    #[serde(default)]
    filetype: Option<String>,
    #[serde(default)]
    tags: Vec<OpenverseTag>,
}

#[derive(Deserialize)]
struct OpenverseTag {
    name: String,
}

async fn search_openverse(
    service: &ImageService,
    client: &Client,
    query: &str,
    limit: usize,
    orientation: Option<ImageOrientation>,
    commercial_only: bool,
) -> Result<Vec<ImageHit>> {
    let mut params = vec![
        ("q", query.to_string()),
        ("page_size", limit.clamp(1, 20).to_string()),
    ];
    if commercial_only {
        params.push(("license_type", "commercial".to_string()));
    }
    if let Some(ori) = orientation {
        let ar = match ori {
            ImageOrientation::Landscape => Some("wide"),
            ImageOrientation::Portrait => Some("tall"),
            ImageOrientation::Square => Some("square"),
            ImageOrientation::Unknown => None,
        };
        if let Some(v) = ar {
            params.push(("aspect_ratio", v.to_string()));
        }
    }

    let request = client.get(&service.url).query(&params);
    let bytes = service.read(request).await?;
    let body: OpenverseResp =
        serde_json::from_slice(&bytes).map_err(|_| invalid_response("openverse"))?;

    Ok(body
        .results
        .into_iter()
        .filter(|i| i.url.starts_with("http"))
        .map(|i| {
            let mime_type = i
                .filetype
                .as_deref()
                .and_then(filetype_to_mime)
                .or_else(|| infer_mime_from_url(&i.url));
            let title = i.title.unwrap_or_else(|| "Untitled image".to_string());
            let aspect_ratio = calc_aspect_ratio(i.width, i.height);
            let orientation = ImageOrientation::from_dimensions(i.width, i.height);
            let license = normalize_license(
                i.license.as_deref().unwrap_or("unknown"),
                i.license_url,
                i.creator,
                i.attribution,
            );
            let tags = i.tags.into_iter().map(|t| t.name).take(10).collect();

            ImageHit {
                media_type: MediaType::Image,
                url: i.url,
                thumbnail_url: i.thumbnail,
                mime_type,
                width: i.width,
                height: i.height,
                aspect_ratio,
                orientation,
                byte_size: i.filesize,
                alt: Some(title.clone()),
                title,
                source: "openverse".to_string(),
                source_page_url: i.foreign_landing_url,
                license,
                tags,
                name_match: None,
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Wikimedia Commons (open photos of places, architecture, science, history)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CommonsResp {
    query: Option<CommonsQuery>,
}

#[derive(Deserialize)]
struct CommonsQuery {
    #[serde(default)]
    pages: HashMap<String, CommonsPage>,
}

#[derive(Deserialize)]
struct CommonsPage {
    #[serde(default)]
    title: String,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    imageinfo: Vec<CommonsImageInfo>,
}

#[derive(Deserialize)]
struct CommonsImageInfo {
    #[serde(default)]
    url: String,
    #[serde(default)]
    thumburl: Option<String>,
    #[serde(default)]
    descriptionurl: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    mime: Option<String>,
    #[serde(default)]
    extmetadata: Option<HashMap<String, CommonsMetaVal>>,
}

#[derive(Deserialize)]
struct CommonsMetaVal {
    #[serde(default)]
    value: serde_json::Value,
}

async fn search_wikimedia_commons(
    service: &ImageService,
    client: &Client,
    query: &str,
    limit: usize,
) -> Result<Vec<ImageHit>> {
    let limit_s = limit.clamp(1, 20).to_string();
    let request = client.get(&service.url).query(&[
        ("action", "query"),
        ("generator", "search"),
        ("gsrnamespace", "6"),
        ("gsrsearch", query),
        ("gsrlimit", limit_s.as_str()),
        ("prop", "imageinfo"),
        ("iiprop", "url|size|mime|extmetadata"),
        ("iiurlwidth", "480"),
        ("format", "json"),
    ]);
    let bytes = service.read(request).await?;
    let body: CommonsResp = service.budget.action_json(&bytes)?;

    let mut pages: Vec<CommonsPage> = body
        .query
        .map(|q| q.pages.into_values().collect())
        .unwrap_or_default();
    pages.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.title.cmp(&b.title)));

    let mut hits = Vec::new();
    for page in pages {
        let Some(info) = page.imageinfo.into_iter().next() else {
            continue;
        };
        if !info.url.starts_with("http") {
            continue;
        }
        let mime_type = info.mime.clone().or_else(|| infer_mime_from_url(&info.url));
        // Skip non-image files in File: namespace (e.g. PDFs, audio, video)
        if let Some(m) = &mime_type {
            if !m.starts_with("image/") {
                continue;
            }
        }

        let meta = info.extmetadata.unwrap_or_default();
        let meta_str = |key: &str| -> Option<String> {
            meta.get(key)
                .and_then(|v| v.value.as_str())
                .map(strip_html_simple)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

        let lic_raw = meta_str("LicenseShortName").unwrap_or_else(|| "unknown".to_string());
        let lic_url = meta_str("LicenseUrl");
        let creator = meta_str("Artist");
        let desc = meta_str("ImageDescription");
        let clean_title = page
            .title
            .strip_prefix("File:")
            .unwrap_or(&page.title)
            .to_string();

        let attribution_text = creator
            .as_deref()
            .map(|c| format!("{clean_title} by {c} ({lic_raw}) via Wikimedia Commons"));
        let license = normalize_license(&lic_raw, lic_url, creator, attribution_text);

        let aspect_ratio = calc_aspect_ratio(info.width, info.height);
        let orientation = ImageOrientation::from_dimensions(info.width, info.height);

        hits.push(ImageHit {
            media_type: MediaType::Image,
            url: info.url,
            thumbnail_url: info.thumburl,
            mime_type,
            width: info.width,
            height: info.height,
            aspect_ratio,
            orientation,
            byte_size: info.size,
            title: clean_title,
            alt: desc.map(|d| d.chars().take(240).collect()),
            source: "wikimedia_commons".to_string(),
            source_page_url: info.descriptionurl,
            license,
            tags: Vec::new(),
            name_match: None,
        });
    }

    Ok(hits)
}

// ---------------------------------------------------------------------------
// NASA Image Library (check each item's credit and terms before reuse)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct NasaResp {
    collection: Option<NasaCollection>,
}

#[derive(Deserialize)]
struct NasaCollection {
    #[serde(default)]
    items: Vec<NasaItem>,
}

#[derive(Deserialize)]
struct NasaItem {
    #[serde(default)]
    data: Vec<NasaData>,
    #[serde(default)]
    links: Vec<NasaLink>,
}

#[derive(Deserialize)]
struct NasaData {
    #[serde(default)]
    nasa_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    secondary_creator: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Deserialize)]
struct NasaLink {
    #[serde(default)]
    href: String,
    #[serde(default)]
    rel: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    size: Option<u64>,
}

async fn search_nasa(
    service: &ImageService,
    client: &Client,
    query: &str,
    limit: usize,
) -> Result<Vec<ImageHit>> {
    let request = client.get(&service.url).query(&[
        ("q", query),
        ("media_type", "image"),
        ("page_size", &limit.clamp(1, 20).to_string()),
    ]);
    let bytes = service.read(request).await?;
    let body: NasaResp = serde_json::from_slice(&bytes).map_err(|_| invalid_response("nasa"))?;

    let items = body.collection.map(|c| c.items).unwrap_or_default();
    let mut hits = Vec::new();
    for item in items {
        let Some(data) = item.data.into_iter().next() else {
            continue;
        };
        let canonical = item
            .links
            .iter()
            .find(|l| l.rel == "canonical")
            .or_else(|| item.links.first());
        let preview = item.links.iter().find(|l| l.rel == "preview");
        let Some(img) = canonical else {
            continue;
        };
        if !img.href.starts_with("http") {
            continue;
        }
        let creator = data.secondary_creator.or_else(|| Some("NASA".to_string()));
        let aspect_ratio = calc_aspect_ratio(img.width, img.height);
        let orientation = ImageOrientation::from_dimensions(img.width, img.height);
        let source_page_url = if !data.nasa_id.is_empty() {
            Some(format!("https://images.nasa.gov/details/{}", data.nasa_id))
        } else {
            None
        };

        hits.push(ImageHit {
            media_type: MediaType::Image,
            url: img.href.clone(),
            thumbnail_url: preview.map(|p| p.href.clone()),
            mime_type: infer_mime_from_url(&img.href).or_else(|| Some("image/jpeg".to_string())),
            width: img.width,
            height: img.height,
            aspect_ratio,
            orientation,
            byte_size: img.size,
            title: data.title,
            alt: data.description.map(|d| d.chars().take(240).collect()),
            source: "nasa".to_string(),
            source_page_url,
            license: ImageLicense {
                // The search API returns a credit, not per-item rights.
                code: "nasa_media".to_string(),
                url: Some("https://www.nasa.gov/nasa-brand-center/images-and-media/".to_string()),
                commercial_ok: false,
                attribution_required: true,
                attribution_text: creator.as_deref().map(|c| format!("Credit: {c}")),
                creator,
            },
            tags: data.keywords.into_iter().take(10).collect(),
            name_match: None,
        });
    }

    Ok(hits)
}

// ---------------------------------------------------------------------------
// Strongly typed helpers
// ---------------------------------------------------------------------------

fn calc_aspect_ratio(width: Option<u32>, height: Option<u32>) -> Option<f64> {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            Some(((w as f64 / h as f64) * 100.0).round() / 100.0)
        }
        _ => None,
    }
}

pub fn normalize_license(
    raw: &str,
    url: Option<String>,
    creator: Option<String>,
    attribution_text: Option<String>,
) -> ImageLicense {
    let base = raw
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    let without_version = match base.rsplit_once('-') {
        Some((label, "1.0" | "2.0" | "2.5" | "3.0" | "4.0")) => label,
        _ => base.as_str(),
    };
    let code = match without_version
        .strip_prefix("cc-")
        .unwrap_or(without_version)
    {
        "cc0" if without_version == "cc0" => "cc0",
        "zero" if without_version == "cc-zero" => "cc0",
        "public-domain" | "public_domain" | "pd" | "pdm" | "public-domain-mark" => "public_domain",
        "by" => "cc-by",
        "by-nd" => "cc-by-nd",
        "by-sa" => "cc-by-sa",
        "by-nc" => "cc-by-nc",
        "by-nc-nd" => "cc-by-nc-nd",
        "by-nc-sa" => "cc-by-nc-sa",
        _ => "unknown",
    };
    let recognized = matches!(
        code,
        "cc0" | "public_domain" | "cc-by" | "cc-by-nd" | "cc-by-sa"
    );
    let conflict = url
        .as_deref()
        .is_some_and(|url| !license_matches(url, code));
    ImageLicense {
        code: if conflict && recognized {
            "conflicting".into()
        } else {
            code.into()
        },
        url: url.filter(|u| web_url(u)),
        commercial_ok: recognized && !conflict,
        attribution_required: conflict || !matches!(code, "public_domain" | "cc0"),
        creator,
        attribution_text,
    }
}

fn web_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn license_matches(raw: &str, code: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !web_url(raw)
        || !matches!(
            url.host_str(),
            Some("creativecommons.org" | "www.creativecommons.org")
        )
    {
        return false;
    }
    let mut path = url.path().trim_start_matches('/').split('/');
    match (path.next(), path.next()) {
        (Some("licenses"), Some(license)) => code.strip_prefix("cc-") == Some(license),
        (Some("publicdomain"), Some("zero")) => code == "cc0",
        (Some("publicdomain"), Some("mark")) => code == "public_domain",
        _ => false,
    }
}

fn filetype_to_mime(ft: &str) -> Option<String> {
    match ft.trim().to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some("image/jpeg".to_string()),
        "png" => Some("image/png".to_string()),
        "webp" => Some("image/webp".to_string()),
        "gif" => Some("image/gif".to_string()),
        "svg" => Some("image/svg+xml".to_string()),
        "avif" => Some("image/avif".to_string()),
        _ => None,
    }
}

fn infer_mime_from_url(url: &str) -> Option<String> {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        Some("image/jpeg".to_string())
    } else if path.ends_with(".png") {
        Some("image/png".to_string())
    } else if path.ends_with(".webp") {
        Some("image/webp".to_string())
    } else if path.ends_with(".gif") {
        Some("image/gif".to_string())
    } else if path.ends_with(".svg") {
        Some("image/svg+xml".to_string())
    } else {
        None
    }
}

fn strip_html_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../pirgano/tests/common/server.rs"]
mod test_server;

#[cfg(test)]
mod tests {
    use super::test_server::{HttpResponse, TestServer};
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn local_search(server: &TestServer) -> ImageSearchEngine {
        let mut cfg = PirganoConfig::default();
        cfg.search.cache_ttl_secs = 60;
        let cache = CacheStore::open_in_memory().unwrap();
        local_search_with(server, cfg, cache)
    }

    fn local_search_with(
        server: &TestServer,
        cfg: PirganoConfig,
        cache: CacheStore,
    ) -> ImageSearchEngine {
        let mut engine = ImageSearchEngine::new(Arc::new(cfg), cache).unwrap();
        for (name, service) in Arc::get_mut(&mut engine.services).unwrap() {
            service.url = server.url(&format!("/{name}"));
        }
        engine
    }

    #[tokio::test]
    async fn filters_before_dedupe_and_keeps_source_attribution() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let server = TestServer::start(move |request| {
            count.fetch_add(1, Ordering::Relaxed);
            let body = match request.path.split('?').next().unwrap() {
                "/openverse" => json!({"results":[
                    {"url":"https://assets.test/shore.png?utm_source=index","width":120,"height":80,"license":"by"},
                    {"url":"https://assets.test/ambiguous.png","width":1200,"height":800,"license":"by-nc"},
                    {"url":"https://user:password@assets.test/misleading.png","width":1200,"height":800,"license":"cc0"}
                ]}),
                "/wikimedia_commons" => json!({"query":{"pages":{
                    "1":{"index":1,"title":"File:shore.png","imageinfo":[{
                        "url":"https://assets.test/shore.png","mime":"image/png","width":1200,"height":800,
                        "descriptionurl":"https://example.org/source","thumburl":"javascript:bad",
                        "extmetadata":{"Artist":{"value":"<b>Alice</b>"},"LicenseShortName":{"value":"CC BY-SA 4.0"},
                            "LicenseUrl":{"value":"https://creativecommons.org/licenses/by-sa/4.0/"}}}]},
                    "2":{"index":2,"imageinfo":[{"url":"https://assets.test/missing.png","width":1200,"height":800}]},
                    "3":{"index":3,"imageinfo":[{"url":"https://assets.test/ambiguous.png","width":1200,"height":800,
                        "extmetadata":{"LicenseShortName":{"value":"CC0"}}}]}
                }}}),
                "/nasa" => {
                    json!({"collection":{"items":[{"data":[{"nasa_id":"sample","secondary_creator":"Example agency"}],
                    "links":[{"href":"https://assets.test/planet.png","width":1200,"height":800,"rel":"canonical"}]}]}})
                }
                _ => panic!("unexpected source"),
            };
            HttpResponse::new(200, body.to_string()).header("Content-Type", "application/json")
        });
        let engine = local_search(&server);
        let mut req: ImageSearchRequest = serde_json::from_value(json!({
            "query":"Mars","sources":["openverse"," OPENVERSE ","wikimedia_commons","nasa"],
            "orientation":"landscape","min_width":800,"mime_types":["IMAGE/PNG"],
            "max_results":usize::MAX,"commercial_only":true
        }))
        .unwrap();
        let result = engine.search(&req).await;
        assert_eq!(result.total_returned, 1, "{result:?}");
        let hit = &result.images[0];
        assert_eq!(hit.source, "wikimedia_commons");
        assert_eq!(
            hit.source_page_url.as_deref(),
            Some("https://example.org/source")
        );
        assert_eq!(hit.license.creator.as_deref(), Some("Alice"));
        assert_eq!(hit.license.code, "cc-by-sa");
        assert!(hit.thumbnail_url.is_none());
        assert!(
            hit.license
                .attribution_text
                .as_ref()
                .unwrap()
                .contains("Alice")
        );
        assert_eq!(engine.search(&req).await.images.len(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        req.commercial_only = false;
        let all = engine.search(&req).await;
        assert_eq!(all.total_returned, 4, "{all:?}");
        let license = |name: &str| {
            &all.images
                .iter()
                .find(|h| h.url.ends_with(name))
                .unwrap()
                .license
        };
        assert_eq!(license("missing.png").code, "unknown");
        assert_eq!(
            license("planet.png").creator.as_deref(),
            Some("Example agency")
        );
        for name in ["missing.png", "planet.png", "ambiguous.png"] {
            assert!(!license(name).commercial_ok);
        }
        req.max_results = 0;
        assert!(engine.search(&req).await.images.is_empty());
        assert_eq!(calls.load(Ordering::Relaxed), 6);
    }

    #[tokio::test]
    async fn a_provider_cooldown_does_not_cache_partial_results_or_repeat_a_request() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        let server = TestServer::start(move |request| {
            count.fetch_add(1, Ordering::Relaxed);
            if request.path.starts_with("/openverse?") {
                HttpResponse::new(
                    200,
                    r#"{"results":[{"url":"https://assets.test/sample.jpg","license":"cc0"}]}"#,
                )
            } else {
                HttpResponse::new(429, "private provider message").header("Retry-After", "30")
            }
        });
        let engine = local_search(&server);
        let req: ImageSearchRequest =
            serde_json::from_value(json!({"query":"private roses"})).unwrap();
        for expected in [2, 3] {
            let resp = engine.search(&req).await;
            assert_eq!(resp.total_returned, 1);
            assert_eq!(resp.provider_stats[1].status, "paced");
            assert!(
                !resp.provider_stats[1]
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("private")
            );
            assert_eq!(attempts.load(Ordering::Relaxed), expected);
        }
    }

    #[test]
    fn normalizes_licenses_and_commercial_flags() {
        let nc = normalize_license("by-nc-nd", None, Some("Alice".into()), None);
        assert_eq!(nc.code, "cc-by-nc-nd");
        assert!(!nc.commercial_ok);
        assert!(nc.attribution_required);

        let cc0 = normalize_license("cc0", None, None, None);
        assert_eq!(cc0.code, "cc0");
        assert!(cc0.commercial_ok);
        assert!(!cc0.attribution_required);

        let by = normalize_license("CC BY-SA 4.0", None, Some("Bob".into()), None);
        assert!(by.commercial_ok);
        assert!(by.attribution_required);
        for label in [
            "not public domain",
            "made by someone",
            "CC BY-NC 4.0",
            "unknown",
            "cc",
            "all rights reserved",
        ] {
            assert!(
                !normalize_license(label, None, None, None).commercial_ok,
                "{label}"
            );
        }
        let mixed = normalize_license(
            "by",
            Some("https://creativecommons.org/licenses/by-nc/4.0/".into()),
            None,
            None,
        );
        assert!(!mixed.commercial_ok);
        assert_eq!(mixed.code, "conflicting");
        assert!(
            !select_sources("workspaces", &[], false)
                .iter()
                .any(|s| s == "nasa")
        );
        assert!(
            select_sources("Hubble telescope", &[], false)
                .iter()
                .any(|s| s == "nasa")
        );
        assert!(
            !select_sources("Kyoto temples", &[], false)
                .iter()
                .any(|s| s == "web_images")
        );
        assert!(
            select_sources("Kyoto temples", &[], true)
                .iter()
                .any(|s| s == "web_images")
        );
        assert_eq!(
            select_sources("anything", &["BING".into()], false),
            vec!["bing"]
        );
        assert_eq!(
            select_sources("anything", &["YANDEX".into(), "web_images".into()], false),
            vec!["yandex", "web_images"]
        );
    }

    #[test]
    fn cache_key_includes_subject_verify_market_and_web_switch() {
        let mut cfg = PirganoConfig::default();
        let req: ImageSearchRequest = serde_json::from_value(json!({
            "query":"Roque Nublo","subject":"Roque Nublo"
        }))
        .unwrap();
        let base = build_cache_key(&req, &cfg);
        let mut other = req.clone();
        other.subject = Some("Roque Nublo Gran".into());
        assert_ne!(base, build_cache_key(&other, &cfg));
        let mut other = req.clone();
        other.verify = false;
        assert_ne!(base, build_cache_key(&other, &cfg));
        cfg.providers.web_images.market = "es-ES".into();
        assert_ne!(base, build_cache_key(&req, &cfg));
        cfg.providers.web_images.market = "en-US".into();
        cfg.providers.web_images.enabled = true;
        assert_ne!(base, build_cache_key(&req, &cfg));
        cfg.providers.web_images.enabled = false;
        cfg.providers.web_images.rotate = true;
        assert_ne!(base, build_cache_key(&req, &cfg));
        cfg.providers.web_images.rotate = false;
        cfg.providers.web_images.engines = vec!["yandex".into()];
        assert_ne!(base, build_cache_key(&req, &cfg));
    }

    #[test]
    fn computes_orientation_and_aspect_ratio() {
        assert_eq!(
            ImageOrientation::from_dimensions(Some(1920), Some(1080)),
            ImageOrientation::Landscape
        );
        assert_eq!(
            ImageOrientation::from_dimensions(Some(800), Some(1200)),
            ImageOrientation::Portrait
        );
        assert_eq!(
            ImageOrientation::from_dimensions(Some(1000), Some(1000)),
            ImageOrientation::Square
        );
        assert_eq!(calc_aspect_ratio(Some(1600), Some(900)), Some(1.78));
    }

    #[cfg(feature = "web-images")]
    mod web_images_tests {
        use super::*;
        use crate::providers::web_images::{Clock, ImageDownloader, WebImages};
        use async_trait::async_trait;
        use std::sync::atomic::{AtomicI64, Ordering};

        struct FixedClock(Arc<AtomicI64>);

        impl Clock for FixedClock {
            fn now_secs(&self) -> i64 {
                self.0.load(Ordering::Relaxed)
            }
        }

        struct StaticDownloader(HashMap<String, Vec<u8>>);

        #[async_trait]
        impl ImageDownloader for StaticDownloader {
            async fn download(&self, url: &Url) -> Result<Vec<u8>> {
                self.0
                    .get(url.as_str())
                    .cloned()
                    .ok_or_else(|| PirganoError::Http("missing test image".into()))
            }
        }

        fn jpeg(width: u32, height: u32) -> Vec<u8> {
            let w = (width as u16).to_be_bytes();
            let h = (height as u16).to_be_bytes();
            vec![
                0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, h[0], h[1], w[0], w[1], 0x01, 0x01, 0x11,
                0x00, 0xFF, 0xD9,
            ]
        }

        fn bing_page(items: &[(&str, &str, &str, &str)]) -> String {
            let mut out = String::from("<div>");
            for (image, page, title, desc) in items {
                let payload = json!({
                    "murl": image,
                    "purl": page,
                    "t": title,
                    "desc": desc
                })
                .to_string();
                let escaped = payload
                    .replace('&', "&amp;")
                    .replace('"', "&quot;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                out.push_str(&format!("<a m=\"{escaped}\" href=\"#\"></a>"));
            }
            out.push_str("</div>");
            out
        }

        fn yandex_page(entities: &[(&str, &str, &str)]) -> String {
            let mut map = serde_json::Map::new();
            for (index, (image, page, title)) in entities.iter().enumerate() {
                map.insert(
                    format!("e{index}"),
                    json!({
                        "pos": index,
                        "origUrl": image,
                        "origWidth": 1600,
                        "origHeight": 900,
                        "alt": title,
                        "snippet": {"url": page, "title": title}
                    }),
                );
            }
            let state = json!({"initialState": {"items": [{"entities": map}]}}).to_string();
            let escaped = state
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!("<html><body><div data-state=\"{escaped}\"></div></body></html>")
        }

        fn openverse_body() -> String {
            json!({"results":[{
                "url":"https://assets.test/openverse.jpg",
                "width":1200,"height":800,"license":"cc0"
            }]})
            .to_string()
        }

        fn set_web_images_test_endpoint(
            engine: &mut ImageSearchEngine,
            cache: CacheStore,
            server: &TestServer,
            image_urls: &[&str],
            market: Option<&str>,
        ) {
            let clock = Arc::new(FixedClock(Arc::new(AtomicI64::new(10_000))));
            let images = image_urls
                .iter()
                .map(|url| (url.to_string(), jpeg(1600, 900)))
                .collect();
            let bing = server.url("/bing");
            let yandex = server.url("/yandex");
            let ddg = server.url("/ddg");
            let ddg_json = server.url("/ddg/i.js");
            let mut web_images = WebImages::for_test(
                cache,
                clock,
                Arc::new(StaticDownloader(images)),
                (&bing, &yandex, &ddg, &ddg_json),
            );
            if let Some(market) = market {
                web_images = web_images.with_market(market);
            }
            engine.web_images = web_images;
        }

        #[tokio::test]
        async fn web_images_is_off_by_default_and_explicit_reports_how_to_enable() {
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let server = TestServer::start(move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                HttpResponse::new(200, openverse_body()).header("Content-Type", "application/json")
            });
            let engine = local_search(&server);
            let req: ImageSearchRequest =
                serde_json::from_value(json!({"query":"Kyoto temples","sources":["web_images"]}))
                    .unwrap();
            let resp = engine.search(&req).await;
            assert_eq!(resp.total_returned, 0);
            assert_eq!(resp.provider_stats.len(), 1);
            let stat = &resp.provider_stats[0];
            assert_eq!(stat.provider, "web_images");
            assert_eq!(stat.status, "disabled");
            let error = stat.error.as_deref().unwrap();
            assert!(error.contains("web_images"), "{error}");
            assert!(error.contains("PIRGANO_ENABLE_WEB_IMAGES"), "{error}");
            assert_eq!(calls.load(Ordering::Relaxed), 0);

            for source in ["bing", "yandex", "duckduckgo"] {
                let req: ImageSearchRequest =
                    serde_json::from_value(json!({"query":"Kyoto temples","sources":[source]}))
                        .unwrap();
                let resp = engine.search(&req).await;
                assert_eq!(resp.provider_stats.len(), 1);
                assert_eq!(resp.provider_stats[0].provider, source);
                assert_eq!(resp.provider_stats[0].status, "disabled");
                let error = resp.provider_stats[0].error.as_deref().unwrap();
                assert!(error.contains("web_images"), "{error}");
                assert_eq!(calls.load(Ordering::Relaxed), 0);
            }

            let default_req: ImageSearchRequest =
                serde_json::from_value(json!({"query":"Kyoto temples"})).unwrap();
            let resp = engine.search(&default_req).await;
            assert!(
                resp.provider_stats.iter().all(|stat| {
                    !matches!(
                        stat.provider.as_str(),
                        "web_images" | "bing" | "yandex" | "duckduckgo"
                    )
                }),
                "{:?}",
                resp.provider_stats
            );
            assert_eq!(resp.total_returned, 1);
            assert!(calls.load(Ordering::Relaxed) >= 1);
        }

        #[tokio::test]
        async fn commercial_only_skips_explicit_and_never_joins_defaults() {
            let calls = Arc::new(AtomicUsize::new(0));
            let bing_calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let bing_count = bing_calls.clone();
            let server = TestServer::start(move |request| {
                if request.path.starts_with("/bing?") {
                    bing_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, bing_page(&[]))
                } else {
                    count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, openverse_body())
                        .header("Content-Type", "application/json")
                }
            });
            let mut cfg = PirganoConfig::default();
            cfg.search.cache_ttl_secs = 60;
            cfg.providers.web_images.enabled = true;
            cfg.providers.web_images.engines = vec!["bing".into()];
            let cache = CacheStore::open_in_memory().unwrap();
            let mut engine = local_search_with(&server, cfg, cache.clone());
            set_web_images_test_endpoint(&mut engine, cache, &server, &[], None);
            let explicit: ImageSearchRequest = serde_json::from_value(json!({
                "query":"Kyoto temples","sources":["web_images"],"commercial_only":true
            }))
            .unwrap();
            let resp = engine.search(&explicit).await;
            assert!(resp.images.is_empty());
            assert_eq!(resp.provider_stats[0].provider, "web_images");
            assert_eq!(resp.provider_stats[0].status, "skipped");
            let error = resp.provider_stats[0].error.as_deref().unwrap();
            assert!(error.contains("commercial_only"), "{error}");
            assert!(error.contains("license"), "{error}");
            assert_eq!(bing_calls.load(Ordering::Relaxed), 0);

            let default: ImageSearchRequest = serde_json::from_value(json!({
                "query":"Kyoto temples","commercial_only":true
            }))
            .unwrap();
            let resp = engine.search(&default).await;
            assert_eq!(resp.total_returned, 1);
            assert!(
                resp.provider_stats.iter().all(|stat| {
                    !matches!(
                        stat.provider.as_str(),
                        "web_images" | "bing" | "yandex" | "duckduckgo"
                    )
                }),
                "{:?}",
                resp.provider_stats
            );
            assert_eq!(bing_calls.load(Ordering::Relaxed), 0);
            assert!(calls.load(Ordering::Relaxed) >= 1);
        }

        #[tokio::test]
        async fn web_images_joins_default_when_enabled_and_cache_key_tracks_the_switch() {
            let bing_calls = Arc::new(AtomicUsize::new(0));
            let openverse_calls = Arc::new(AtomicUsize::new(0));
            let bing_count = bing_calls.clone();
            let openverse_count = openverse_calls.clone();
            let bing_body = bing_page(&[(
                "https://images.example.org/kyoto.jpg",
                "https://www.example.org/kyoto",
                "Kyoto temple photo",
                "Kyoto temple",
            )]);
            let server = TestServer::start(move |request| {
                if request.path.starts_with("/bing?") {
                    bing_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, bing_body.clone())
                } else if request.path.starts_with("/openverse?") {
                    openverse_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, openverse_body())
                        .header("Content-Type", "application/json")
                } else {
                    HttpResponse::new(200, r#"{"query":{"pages":{}}}"#)
                        .header("Content-Type", "application/json")
                }
            });
            let cache = CacheStore::open_in_memory().unwrap();
            let mut cfg = PirganoConfig::default();
            cfg.search.cache_ttl_secs = 60;
            cfg.providers.web_images.enabled = true;
            cfg.providers.web_images.engines = vec!["bing".into()];
            cfg.providers.web_images.market = "es-ES".into();
            let mut engine = local_search_with(&server, cfg.clone(), cache.clone());
            set_web_images_test_endpoint(
                &mut engine,
                cache.clone(),
                &server,
                &["https://images.example.org/kyoto.jpg"],
                Some("es-ES"),
            );
            let req: ImageSearchRequest =
                serde_json::from_value(json!({"query":"Kyoto temples"})).unwrap();
            let first = engine.search(&req).await;
            assert_eq!(first.total_returned, 2, "{first:?}");
            let bing = first
                .provider_stats
                .iter()
                .find(|stat| stat.provider == "bing")
                .unwrap();
            assert_eq!(bing.status, "ok");
            assert!(
                bing.error.as_deref().unwrap_or_default().contains("es-ES"),
                "bing provider_stats reports the market: {:?}",
                bing.error
            );
            assert!(first.images.iter().any(|hit| hit.source == "bing"));
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1);
            assert_eq!(openverse_calls.load(Ordering::Relaxed), 1);

            let cached = engine.search(&req).await;
            assert_eq!(cached.total_returned, 2);
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1);
            assert_eq!(openverse_calls.load(Ordering::Relaxed), 1);

            cfg.providers.web_images.enabled = false;
            let disabled = local_search_with(&server, cfg, cache.clone());
            let after_disable = disabled.search(&req).await;
            assert_eq!(after_disable.total_returned, 1);
            assert!(
                after_disable
                    .provider_stats
                    .iter()
                    .all(|stat| stat.provider != "bing")
            );
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1);
            assert_eq!(openverse_calls.load(Ordering::Relaxed), 2);
        }

        #[tokio::test]
        async fn web_images_decoy_page_is_never_cached() {
            let bing_calls = Arc::new(AtomicUsize::new(0));
            let openverse_calls = Arc::new(AtomicUsize::new(0));
            let bing_count = bing_calls.clone();
            let openverse_count = openverse_calls.clone();
            let decoy = bing_page(&[
                (
                    "https://images.example.org/logo1.png",
                    "https://founder.example.org/a",
                    "OpenAI logo",
                    "Company logo",
                ),
                (
                    "https://images.example.org/logo2.png",
                    "https://winbuzzer.example.org/b",
                    "OpenAI logo mark",
                    "News logo",
                ),
                (
                    "https://images.example.org/logo3.png",
                    "https://logosworld.example.org/c",
                    "OpenAI wordmark",
                    "Vector logo",
                ),
            ]);
            let server = TestServer::start(move |request| {
                if request.path.starts_with("/bing?") {
                    bing_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, decoy.clone())
                } else if request.path.starts_with("/openverse?") {
                    openverse_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, openverse_body())
                        .header("Content-Type", "application/json")
                } else {
                    HttpResponse::new(200, r#"{"query":{"pages":{}}}"#)
                        .header("Content-Type", "application/json")
                }
            });
            let cache = CacheStore::open_in_memory().unwrap();
            let mut cfg = PirganoConfig::default();
            cfg.search.cache_ttl_secs = 60;
            cfg.providers.web_images.enabled = true;
            cfg.providers.web_images.engines = vec!["bing".into()];
            let mut engine = local_search_with(&server, cfg, cache.clone());
            set_web_images_test_endpoint(&mut engine, cache, &server, &[], None);
            let req: ImageSearchRequest = serde_json::from_value(json!({
                "query":"Kyoto temples","sources":["bing","openverse"]
            }))
            .unwrap();
            for expected_calls in [1usize, 2] {
                let resp = engine.search(&req).await;
                assert_eq!(resp.total_returned, 1);
                let bing = resp
                    .provider_stats
                    .iter()
                    .find(|stat| stat.provider == "bing")
                    .unwrap();
                assert_eq!(bing.status, "poisoned", "{:?}", bing.error);
                assert!(resp.images.iter().all(|hit| hit.source != "bing"));
                assert_eq!(bing_calls.load(Ordering::Relaxed), expected_calls);
                assert_eq!(openverse_calls.load(Ordering::Relaxed), expected_calls);
            }
        }

        #[tokio::test]
        async fn web_images_both_engines_blocked_is_reported_and_not_cached() {
            let bing_calls = Arc::new(AtomicUsize::new(0));
            let yandex_calls = Arc::new(AtomicUsize::new(0));
            let bing_count = bing_calls.clone();
            let yandex_count = yandex_calls.clone();
            let server = TestServer::start(move |request| {
                if request.path.starts_with("/bing?") {
                    bing_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(403, "no")
                } else if request.path.starts_with("/yandex?") {
                    yandex_count.fetch_add(1, Ordering::Relaxed);
                    HttpResponse::new(200, "<html>showcaptcha</html>")
                } else {
                    HttpResponse::new(404, "")
                }
            });
            let cache = CacheStore::open_in_memory().unwrap();
            let mut cfg = PirganoConfig::default();
            cfg.search.cache_ttl_secs = 60;
            cfg.providers.web_images.enabled = true;
            cfg.providers.web_images.engines = vec!["bing".into(), "yandex".into()];
            let mut engine = local_search_with(&server, cfg, cache.clone());
            set_web_images_test_endpoint(&mut engine, cache, &server, &[], None);
            let req: ImageSearchRequest =
                serde_json::from_value(json!({"query":"Kyoto temples","sources":["web_images"]}))
                    .unwrap();
            let first = engine.search(&req).await;
            assert!(first.images.is_empty());
            assert_eq!(first.provider_stats.len(), 2, "{:?}", first.provider_stats);
            assert_eq!(first.provider_stats[0].provider, "bing");
            assert_eq!(first.provider_stats[0].status, "blocked");
            assert!(
                first.provider_stats[0]
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("en-US")
            );
            assert_eq!(first.provider_stats[1].provider, "yandex");
            assert_eq!(first.provider_stats[1].status, "blocked");
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1);
            assert_eq!(yandex_calls.load(Ordering::Relaxed), 1);

            // Not cached: the second call builds fresh stats (both engines are now suspended)
            // instead of returning the first blocked response from cache.
            let second = engine.search(&req).await;
            assert!(second.images.is_empty());
            assert_eq!(second.provider_stats.len(), 2);
            assert_eq!(second.provider_stats[0].status, "suspended");
            assert_eq!(second.provider_stats[1].status, "suspended");
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1);
            assert_eq!(yandex_calls.load(Ordering::Relaxed), 1);
        }

        #[tokio::test]
        async fn subject_filters_yandex_through_the_image_request() {
            let body = yandex_page(&[
                (
                    "https://images.example.org/menton.jpg",
                    "https://www.example.org/menton",
                    "Menton France",
                ),
                (
                    "https://images.example.org/mentoan.jpg",
                    "https://www.example.org/mentoan",
                    "Mentoan Nara ramen",
                ),
            ]);
            let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
            let cache = CacheStore::open_in_memory().unwrap();
            let mut cfg = PirganoConfig::default();
            cfg.search.cache_ttl_secs = 60;
            cfg.providers.web_images.enabled = true;
            cfg.providers.web_images.engines = vec!["yandex".into()];
            let mut engine = local_search_with(&server, cfg, cache.clone());
            set_web_images_test_endpoint(
                &mut engine,
                cache,
                &server,
                &["https://images.example.org/mentoan.jpg"],
                None,
            );
            let req: ImageSearchRequest = serde_json::from_value(json!({
                "query":"Mentoan Nara","sources":["yandex"],"subject":"Mentoan"
            }))
            .unwrap();
            let resp = engine.search(&req).await;
            assert_eq!(resp.total_returned, 1, "{resp:?}");
            let hit = &resp.images[0];
            assert_eq!(hit.source, "yandex");
            assert_eq!(hit.url, "https://images.example.org/mentoan.jpg");
            assert_eq!(hit.name_match, Some(true));
            let stat = &resp.provider_stats[0];
            assert_eq!(stat.status, "ok");
            assert!(
                stat.error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("dropped 1"),
                "{:?}",
                stat.error
            );
        }
    }
}
