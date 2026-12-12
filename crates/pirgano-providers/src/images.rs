use crate::query_utils::clean_query;
use futures::stream::{FuturesUnordered, StreamExt};
use pirgano_core::url_norm::normalize_url;
use pirgano_core::{
    ImageHit, ImageLicense, ImageOrientation, ImageSearchRequest, ImageSearchResponse, MediaType,
    PirganoConfig, PirganoError, ProviderStat, Result, SourceTrust,
};
use pirgano_fetch::CacheStore;
use reqwest::Client;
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

#[derive(Clone)]
pub struct ImageSearchEngine {
    cfg: Arc<PirganoConfig>,
    client: Client,
    cache: CacheStore,
}

impl ImageSearchEngine {
    pub fn new(cfg: Arc<PirganoConfig>, cache: CacheStore) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_millis(
                cfg.search.provider_timeout_ms + 2_000,
            ))
            .user_agent(&cfg.general.user_agent)
            .build()
            .map_err(|e| PirganoError::Http(format!("image http client: {e}")))?;

        Ok(Self { cfg, client, cache })
    }

    pub async fn search(&self, req: &ImageSearchRequest) -> ImageSearchResponse {
        let start = Instant::now();
        let trimmed = req.query.trim();
        if trimmed.is_empty() {
            return ImageSearchResponse {
                query: String::new(),
                total_returned: 0,
                images: Vec::new(),
                provider_stats: Vec::new(),
                latency_ms: 0,
                source_trust: SourceTrust::UntrustedWeb,
            };
        }

        let cache_key = build_cache_key(req);
        if let Some(cached_json) = self.cache.get_kv(&cache_key).await {
            if let Ok(mut cached) = serde_json::from_str::<ImageSearchResponse>(&cached_json) {
                cached.latency_ms = start.elapsed().as_millis() as u64;
                metrics::counter!("pirgano_image_cache_hits_total").increment(1);
                return cached;
            }
        }
        metrics::counter!("pirgano_image_cache_misses_total").increment(1);

        let sources = select_sources(trimmed, &req.sources);
        let cleaned = clean_query(trimmed);
        let per_source = (req.max_results * 2).clamp(8, 25);
        let timeout = Duration::from_millis(self.cfg.search.provider_timeout_ms + 1_000);

        let mut futs = FuturesUnordered::new();
        for src in sources {
            let client = self.client.clone();
            let q = cleaned.clone();
            let orientation = req.orientation;
            let commercial_only = req.commercial_only;
            futs.push(async move {
                let t0 = Instant::now();
                let res = tokio::time::timeout(timeout, async {
                    match src.as_str() {
                        "openverse" => {
                            search_openverse(&client, &q, per_source, orientation, commercial_only)
                                .await
                        }
                        "wikimedia_commons" => {
                            search_wikimedia_commons(&client, &q, per_source).await
                        }
                        "nasa" => search_nasa(&client, &q, per_source).await,
                        _ => Ok(Vec::new()),
                    }
                })
                .await;
                let elapsed = t0.elapsed().as_millis() as u64;
                match res {
                    Ok(Ok(hits)) => {
                        let count = hits.len();
                        (
                            hits,
                            ProviderStat {
                                provider: src,
                                status: "ok".into(),
                                hits: count,
                                latency_ms: elapsed,
                                error: None,
                                served_by: Vec::new(),
                            },
                        )
                    }
                    Ok(Err(e)) => (
                        Vec::new(),
                        ProviderStat {
                            provider: src,
                            status: "error".into(),
                            hits: 0,
                            latency_ms: elapsed,
                            error: Some(e.to_string()),
                            served_by: Vec::new(),
                        },
                    ),
                    Err(_) => (
                        Vec::new(),
                        ProviderStat {
                            provider: src,
                            status: "timeout".into(),
                            hits: 0,
                            latency_ms: elapsed,
                            error: Some("provider timeout".into()),
                            served_by: Vec::new(),
                        },
                    ),
                }
            });
        }

        let mut all_hits: Vec<ImageHit> = Vec::new();
        let mut provider_stats: Vec<ProviderStat> = Vec::new();
        while let Some((hits, stat)) = futs.next().await {
            provider_stats.push(stat);
            all_hits.extend(hits);
        }

        // Deduplicate & apply strict typed filters
        let mut seen: HashSet<String> = HashSet::new();
        let mut filtered: Vec<ImageHit> = Vec::new();
        let allowed_mimes: HashSet<String> = req
            .mime_types
            .iter()
            .map(|m| m.to_ascii_lowercase())
            .collect();

        for hit in all_hits {
            let Some(canon) = normalize_url(&hit.url) else {
                continue;
            };
            if !seen.insert(canon) {
                continue;
            }
            if req.commercial_only && !hit.license.commercial_ok {
                continue;
            }
            if let Some(wanted_ori) = req.orientation {
                if wanted_ori != ImageOrientation::Unknown && hit.orientation != wanted_ori {
                    continue;
                }
            }
            if let Some(min_w) = req.min_width {
                if hit.width.unwrap_or(0) < min_w {
                    continue;
                }
            }
            if let Some(min_h) = req.min_height {
                if hit.height.unwrap_or(0) < min_h {
                    continue;
                }
            }
            if !allowed_mimes.is_empty() {
                let m = hit
                    .mime_type
                    .as_deref()
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if !allowed_mimes.contains(&m) {
                    continue;
                }
            }
            filtered.push(hit);
        }

        // Prefer raster images (jpeg/png/webp) with known dimensions and commercial-safe licenses
        filtered.sort_by(|a, b| {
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

        filtered.truncate(req.max_results.clamp(1, 50));

        let resp = ImageSearchResponse {
            query: trimmed.to_string(),
            total_returned: filtered.len(),
            images: filtered,
            provider_stats,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        };

        if !resp.images.is_empty() {
            if let Ok(json) = serde_json::to_string(&resp) {
                self.cache
                    .put_kv(&cache_key, &json, self.cfg.search.cache_ttl_secs)
                    .await;
            }
        }

        resp
    }
}

fn select_sources(query: &str, explicit: &[String]) -> Vec<String> {
    if !explicit.is_empty() {
        return explicit
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "openverse" | "wikimedia_commons" | "nasa"))
            .collect();
    }
    let mut out = vec!["openverse".to_string(), "wikimedia_commons".to_string()];
    let lower = query.to_ascii_lowercase();
    if SPACE_SCIENCE_HINTS.iter().any(|h| lower.contains(h)) {
        out.push("nasa".to_string());
    }
    out
}

fn build_cache_key(req: &ImageSearchRequest) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "{}|{}|{:?}|{:?}|{:?}|{}|{:?}|{:?}",
        req.query.trim().to_ascii_lowercase(),
        req.max_results,
        req.orientation,
        req.min_width,
        req.min_height,
        req.commercial_only,
        req.mime_types,
        req.sources
    ));
    format!("images:{}", hex::encode(hasher.finalize()))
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

    let resp = client
        .get("https://api.openverse.org/v1/images/")
        .query(&params)
        .send()
        .await
        .map_err(|e| PirganoError::Provider {
            provider: "openverse".into(),
            message: e.to_string(),
        })?;

    if !resp.status().is_success() {
        return Err(PirganoError::Provider {
            provider: "openverse".into(),
            message: format!("HTTP {}", resp.status()),
        });
    }

    let body: OpenverseResp = resp.json().await.map_err(|e| PirganoError::Provider {
        provider: "openverse".into(),
        message: format!("decode json: {e}"),
    })?;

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
    client: &Client,
    query: &str,
    limit: usize,
) -> Result<Vec<ImageHit>> {
    let limit_s = limit.clamp(1, 20).to_string();
    let resp = client
        .get("https://commons.wikimedia.org/w/api.php")
        .query(&[
            ("action", "query"),
            ("generator", "search"),
            ("gsrnamespace", "6"),
            ("gsrsearch", query),
            ("gsrlimit", limit_s.as_str()),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|mime|extmetadata"),
            ("iiurlwidth", "480"),
            ("format", "json"),
        ])
        .send()
        .await
        .map_err(|e| PirganoError::Provider {
            provider: "wikimedia_commons".into(),
            message: e.to_string(),
        })?;

    if !resp.status().is_success() {
        return Err(PirganoError::Provider {
            provider: "wikimedia_commons".into(),
            message: format!("HTTP {}", resp.status()),
        });
    }

    let body: CommonsResp = resp.json().await.map_err(|e| PirganoError::Provider {
        provider: "wikimedia_commons".into(),
        message: format!("decode json: {e}"),
    })?;

    let mut pages: Vec<CommonsPage> = body
        .query
        .map(|q| q.pages.into_values().collect())
        .unwrap_or_default();
    pages.sort_by_key(|p| p.index);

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

        let lic_raw = meta_str("LicenseShortName").unwrap_or_else(|| "cc-by-sa".to_string());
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
        });
    }

    Ok(hits)
}

// ---------------------------------------------------------------------------
// NASA Image Library (public domain space & science imagery, keyless)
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

async fn search_nasa(client: &Client, query: &str, limit: usize) -> Result<Vec<ImageHit>> {
    let resp = client
        .get("https://images-api.nasa.gov/search")
        .query(&[
            ("q", query),
            ("media_type", "image"),
            ("page_size", &limit.clamp(1, 20).to_string()),
        ])
        .send()
        .await
        .map_err(|e| PirganoError::Provider {
            provider: "nasa".into(),
            message: e.to_string(),
        })?;

    if !resp.status().is_success() {
        return Err(PirganoError::Provider {
            provider: "nasa".into(),
            message: format!("HTTP {}", resp.status()),
        });
    }

    let body: NasaResp = resp.json().await.map_err(|e| PirganoError::Provider {
        provider: "nasa".into(),
        message: format!("decode json: {e}"),
    })?;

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
                code: "public_domain".to_string(),
                url: Some("https://www.nasa.gov/nasa-brand-center/images-and-media/".to_string()),
                commercial_ok: true,
                attribution_required: false,
                attribution_text: creator.as_deref().map(|c| format!("Credit: {c}")),
                creator,
            },
            tags: data.keywords.into_iter().take(10).collect(),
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
    let lc = raw.trim().to_ascii_lowercase();
    let is_pd = lc.contains("public domain")
        || lc == "pd"
        || lc == "pdm"
        || lc == "cc0"
        || lc.starts_with("cc0 ")
        || lc.contains("no known copyright");
    let is_nc = lc.contains("nc");

    let code = if lc == "cc0" || lc.starts_with("cc0 ") {
        "cc0".to_string()
    } else if is_pd {
        "public_domain".to_string()
    } else if lc.starts_with("by") {
        format!("cc-{lc}")
    } else {
        lc.replace(' ', "-")
    };

    ImageLicense {
        code,
        url,
        commercial_ok: !is_nc && (is_pd || lc.contains("by") || lc.contains("cc")),
        attribution_required: !is_pd,
        creator,
        attribution_text,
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
mod tests {
    use super::*;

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
}
