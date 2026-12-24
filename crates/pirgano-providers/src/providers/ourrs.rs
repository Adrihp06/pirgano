use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use pirgano_core::config::OurrsConfig;
use pirgano_core::{Freshness, GeoNear, PirganoError, PlaceMetadata, Result, SearchCategory};
use reqwest::Client;
use serde_json::{Value, json};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

pub type OurrsLimiter = Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>;

pub fn new_shared_ourrs_limiter() -> OurrsLimiter {
    // OURRS free developer keys allow 100 req/min (~1.66/s). Keep safe headroom with burst.
    let quota = Quota::with_period(Duration::from_millis(650))
        .expect("valid period")
        .allow_burst(NonZeroU32::new(8).unwrap());
    Arc::new(RateLimiter::direct(quota))
}

/// OURRS (OpenWebIndex Universal Research Retrieval System — University of Passau / OpenWebSearch.eu).
/// Searches 1.4B+ web pages from the European Open Web Index via `POST /api/public/v1/search`.
///
/// Supports OURRS native query syntax directly: `"exact phrase"`, `+required`, `-excluded`,
/// `title:value`, `host:domain.tld`.
pub struct OurrsProvider {
    client: Client,
    cfg: OurrsConfig,
    limiter: OurrsLimiter,
}

impl OurrsProvider {
    pub fn new(client: Client, cfg: OurrsConfig, limiter: OurrsLimiter) -> Self {
        Self {
            client,
            cfg,
            limiter,
        }
    }
}

/// OURRS Conversations (`POST /api/public/v1/conversations`): searches real forum threads,
/// Q&A, reviews, and community discussions indexed in the European Open Web Index.
/// Shares the same free OURRS API key and 100 req/min rate limiter as `OurrsProvider`.
pub struct OurrsConversationsProvider {
    client: Client,
    cfg: OurrsConfig,
    limiter: OurrsLimiter,
}

impl OurrsConversationsProvider {
    pub fn new(client: Client, cfg: OurrsConfig, limiter: OurrsLimiter) -> Self {
        Self {
            client,
            cfg,
            limiter,
        }
    }
}

#[async_trait]
impl SearchProvider for OurrsConversationsProvider {
    fn name(&self) -> &'static str {
        "ourrs_conversations"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let api_key = self
            .cfg
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .ok_or_else(|| PirganoError::Provider {
                provider: "ourrs_conversations".into(),
                message: "missing OURRS API key".into(),
            })?;

        if self.limiter.check().is_err() {
            return Err(PirganoError::Provider {
                provider: "ourrs_conversations".into(),
                message: "paced: skipped non-blocking to respect 100 req/min limit".into(),
            });
        }

        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/api/public/v1/conversations");
        let payload = json!({
            "query": q.query,
            "corpus": self.cfg.corpus,
            "limit": q.limit.clamp(1, 10),
            "result_fields": "short",
        });

        let resp = self
            .client
            .post(&url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "ourrs_conversations".into(),
                message: format!("request failed: {}", sanitize_reqwest_err(&e)),
            })?;

        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(PirganoError::Provider {
                provider: "ourrs_conversations".into(),
                message: "rate_limited HTTP 429".into(),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "ourrs_conversations".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: Value = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "ourrs_conversations".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(parse_ourrs_hits(&body, q.near))
    }
}

#[async_trait]
impl SearchProvider for OurrsProvider {
    fn name(&self) -> &'static str {
        "ourrs"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let api_key = self
            .cfg
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .ok_or_else(|| PirganoError::Provider {
                provider: "ourrs".into(),
                message: "missing OURRS API key".into(),
            })?;

        if self.limiter.check().is_err() {
            return Err(PirganoError::Provider {
                provider: "ourrs".into(),
                message: "paced: skipped non-blocking to respect 100 req/min limit".into(),
            });
        }

        // Always query the clean web index (`/api/public/v1/search`) rather than `/places`
        // (which is heavily skewed toward Schema.org hotel/rental/classifieds aggregators).
        self.search_documents(q, api_key).await
    }
}

impl OurrsProvider {
    async fn search_documents(&self, q: &ProviderQuery, api_key: &str) -> Result<Vec<RawHit>> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/api/public/v1/search");

        let corpus = if q.category == SearchCategory::Academic {
            "owires"
        } else {
            self.cfg.corpus.as_str()
        };

        // For Places queries without explicit OURRS operators, apply the OURRS Search Guide:
        // strip redundant trailing country names, deduplicate slash/sub-ward tokens,
        // and prefix the locality token with `+` so OURRS never silently drops the target city.
        let effective_query = if has_explicit_ourrs_ops(&q.query) {
            q.query.clone()
        } else if q.category == SearchCategory::Places {
            format_ourrs_places_query(&q.query)
        } else if matches!(q.category, SearchCategory::General | SearchCategory::Auto) {
            format_ourrs_general_query(&q.query)
        } else {
            q.query.clone()
        };

        let mut payload = json!({
            "query": effective_query,
            "corpus": corpus,
            "limit": q.limit.clamp(1, 25),
            "ranking": self.cfg.ranking,
            "latency_mode": self.cfg.latency_mode,
            "dedup": true,
            "one_per_domain": true,
            "result_fields": "short",
        });

        // Script/language routing: prevents non-Latin queries (e.g. Japanese kanji/kana) from
        // returning irrelevant German/Swedish pages, and honors explicit `lang`.
        if let Some(langs) = detect_ourrs_languages(&q.query, &q.lang, q.lang_explicit) {
            payload["languages"] = json!(langs);
        }

        if let Some(after) = freshness_to_iso_date(q.freshness) {
            payload["published_after"] = json!(after);
        }

        let resp = self
            .client
            .post(&url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "ourrs".into(),
                message: format!("request failed: {}", sanitize_reqwest_err(&e)),
            })?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(PirganoError::Provider {
                provider: "ourrs".into(),
                message: format!("auth failed HTTP {status} (check OURRS API key/expiry)"),
            });
        }
        if status.as_u16() == 429 {
            return Err(PirganoError::Provider {
                provider: "ourrs".into(),
                message: "rate_limited HTTP 429 (100 req/min)".into(),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "ourrs".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: Value = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "ourrs".into(),
            message: format!("decode json: {e}"),
        })?;

        let mut hits = parse_ourrs_hits(&body, q.near);
        if q.category == SearchCategory::Places {
            hits = filter_places_web_hits(&q.query, q.near.is_some(), hits);
        }
        Ok(hits)
    }
}

const LODGING_QUERY_CUES: &[&str] = &[
    "hotel",
    "hostal",
    "hostel",
    "alojamiento",
    "resort",
    "camping",
    "parador",
    "ryokan",
    "b&b",
    "bed and breakfast",
    "motel",
    "inn",
    "guest house",
    "guesthouse",
    "pousada",
    "albergo",
    "pension",
    "pensión",
    "apartamento",
    "apartment",
    "villa ",
];

const LODGING_SPAM_DOMAINS: &[&str] = &[
    "booking.com",
    "airbnb.",
    "kayak.",
    "hostelworld.",
    "expedia.",
    "hotels.com",
    "agoda.",
    "trivago.",
    "vrbo.",
    "ubereats.",
    "babysits.",
    "toptata.",
    "dansommer.",
    "mediavacation",
    "mediavacanze",
    "mediavacaciones",
    "bedroomvillas.",
    "sunnysteve.",
    "hotelmar.",
    "hotelcosta.",
    "ohotel.",
    "quehoteles.",
    "secretplaces.",
    "sunotel.",
    "theweatheroutlook.",
    "free2move.",
    "navitime.",
    "trip.com",
    "hoteles.com",
    "logitravel.",
    "destinia.",
];

const LODGING_SPAM_TITLE_CUES: &[&str] = &[
    "vacation rental",
    "alquiler vacaciones",
    "ferienhaus",
    "case vacanze",
    "3-bedroom",
    "2-bedroom",
    "1-bedroom",
    "apartamento a ",
    "apartment near",
    "weather forecast",
    "canguro en ",
    "babysitting",
    "adults friendly",
    "boutique hotel",
    "hostal ",
];

/// Filter OURRS web hits for `category == Places`:
/// 1. Drop hotel/rental/OTA/classifieds spam unless the query itself asks for lodging.
/// 2. When `near` is set and a web hit carries no coordinates, verify it mentions the
///    query's locality (when Latin script with >=2 words) so pages from distant cities
///    (e.g. Berga/Coriano/El Papiol) don't pollute local POI lookups.
fn filter_places_web_hits(raw_query: &str, has_near: bool, hits: Vec<RawHit>) -> Vec<RawHit> {
    let q_lower = raw_query.to_lowercase();
    let wants_lodging = LODGING_QUERY_CUES.iter().any(|c| q_lower.contains(c));

    let locality_hint: Option<String> = if has_near && !contains_cjk(raw_query) {
        let (stripped, _) = extract_country_filter(raw_query);
        let parts: Vec<&str> = stripped.split_whitespace().collect();
        if parts.len() >= 2 {
            let last = parts.last().unwrap().split('/').last().unwrap_or("");
            let folded = fold_ascii_simple(last);
            (folded.len() >= 3).then_some(folded)
        } else {
            None
        }
    } else {
        None
    };

    hits.into_iter()
        .filter(|h| {
            if !wants_lodging {
                let u_lc = h.url.to_ascii_lowercase();
                let t_lc = h.title.to_lowercase();
                if LODGING_SPAM_DOMAINS.iter().any(|d| u_lc.contains(d))
                    || LODGING_SPAM_TITLE_CUES.iter().any(|c| t_lc.contains(c))
                {
                    return false;
                }
            }
            if let Some(ref loc) = locality_hint {
                let has_verified_coords = h.place.as_ref().and_then(|p| p.distance_km).is_some();
                if !has_verified_coords {
                    let hay = fold_ascii_simple(&format!("{} {} {}", h.title, h.snippet, h.url));
                    if !hay.contains(loc.as_str()) {
                        return false;
                    }
                }
            }
            true
        })
        .collect()
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        )
    })
}

fn fold_ascii_simple(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// Detect OURRS `languages` filter for non-Latin scripts (Japanese, Korean, Cyrillic, Greek,
/// Arabic) or explicit caller language. Leaves Latin auto-detected queries open so multilingual
/// European sites (e.g. Spanish/Catalan/Italian/English) are not over-filtered.
fn detect_ourrs_languages(query: &str, lang: &str, lang_explicit: bool) -> Option<Vec<String>> {
    let mut has_kana = false;
    let mut has_cjk = false;
    let mut has_hangul = false;
    let mut has_cyrillic = false;
    let mut has_greek = false;
    let mut has_arabic = false;
    let mut has_latin = false;

    for ch in query.chars() {
        match ch as u32 {
            0x3040..=0x30FF | 0x31F0..=0x31FF => has_kana = true,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => has_cjk = true,
            0xAC00..=0xD7AF | 0x1100..=0x11FF => has_hangul = true,
            0x0400..=0x04FF => has_cyrillic = true,
            0x0370..=0x03FF => has_greek = true,
            0x0600..=0x06FF => has_arabic = true,
            0x0041..=0x007A => has_latin = true,
            _ => {}
        }
    }

    if has_kana || (has_cjk && (lang == "ja" || !has_hangul)) {
        let mut out = vec!["ja".to_string()];
        if has_cjk && !has_kana && lang == "zh" {
            out = vec!["zh".to_string()];
        }
        if has_latin {
            out.push("en".to_string());
        }
        return Some(out);
    }
    if has_hangul {
        let mut out = vec!["ko".to_string()];
        if has_latin {
            out.push("en".to_string());
        }
        return Some(out);
    }
    if has_greek {
        return Some(vec!["el".to_string(), "en".to_string()]);
    }
    if has_cyrillic {
        return Some(vec!["ru".to_string(), "uk".to_string(), "en".to_string()]);
    }
    if has_arabic {
        return Some(vec!["ar".to_string(), "en".to_string()]);
    }
    if lang_explicit && lang.len() == 2 {
        return Some(vec![lang.to_ascii_lowercase()]);
    }
    None
}

fn has_explicit_ourrs_ops(q: &str) -> bool {
    q.contains('"')
        || q.contains("title:")
        || q.contains("host:")
        || q.split_whitespace()
            .any(|t| t.starts_with('+') || t.starts_with('-'))
}

/// Apply OURRS Search Guide hygiene for plain Places queries:
/// - Strip redundant trailing country names ("España", "Italia", ...)
/// - Normalize slash-bilingual tokens ("l'Alguer/Alghero" -> "Alghero") and dedupe words
/// - Prefix the locality (final word) with `+` (and for 2-word queries, both words)
///   so OURRS does not silently drop the city and drift to another continent.
fn format_ourrs_places_query(raw: &str) -> String {
    let (stripped, _) = extract_country_filter(raw);
    let mut tokens: Vec<String> = Vec::new();
    for w in stripped.split_whitespace() {
        let clean = w.split('/').last().unwrap_or(w).trim();
        if clean.is_empty() {
            continue;
        }
        if !tokens.iter().any(|t| t.eq_ignore_ascii_case(clean)) {
            tokens.push(clean.to_string());
        }
    }
    // For Japanese/CJK queries like "一富士 名古屋市中区 名古屋市", drop a ward token
    // that already contains the city token (e.g. "名古屋市中区" contains "名古屋市") so
    // Vespa doesn't drop recall on overly specific ward names.
    if contains_cjk(&stripped) && tokens.len() >= 3 {
        let last = tokens.last().cloned().unwrap_or_default();
        tokens.retain(|t| t == &last || !t.contains(&last));
    }
    if tokens.len() == 2 {
        return format!("+{} +{}", tokens[0], tokens[1]);
    }
    if tokens.len() >= 3 {
        if let Some(last) = tokens.last_mut() {
            if last.chars().count() >= 3 || contains_cjk(last) {
                *last = format!("+{last}");
            }
        }
    }
    tokens.join(" ")
}

/// General queries: drop function words ("how", "qué", "der") and require (`+`) the capitalised
/// words, usually the subject ("+Dolomites", "+Alhambra"), so OURRS stops answering "best hiking
/// trails in the Dolomites" with hiking lists from anywhere. Tested by replaying 80 recorded
/// searches with each rewrite: useless OURRS hits 306 -> 288 of 800, DCG@10 4.72 -> 4.79;
/// requiring every word instead dropped it to 4.51 (bench 2026-12-11). Falls back to the raw
/// query when nothing would be left.
fn format_ourrs_general_query(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for w in raw.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-')) {
        let w = w.trim_matches(|c: char| c == '\'' || c == '-');
        let len = w.chars().count();
        if len == 0 || crate::general_rank::is_stopword(&crate::engine::fold_basic(w)) {
            continue;
        }
        let digits = w.chars().all(|c| c.is_ascii_digit());
        let capital = w.chars().next().is_some_and(char::is_uppercase);
        if len >= 3 || digits || (len == 1 && capital) {
            out.push(if capital && len >= 3 && !contains_cjk(w) {
                format!("+{w}")
            } else {
                w.to_string()
            });
        }
    }
    if out.is_empty() {
        raw.to_string()
    } else {
        out.join(" ")
    }
}

fn sanitize_reqwest_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timeout".to_string()
    } else if e.is_connect() {
        "connection error".to_string()
    } else {
        e.status()
            .map(|s| format!("HTTP {s}"))
            .unwrap_or_else(|| "network error".to_string())
    }
}

fn freshness_to_iso_date(f: Freshness) -> Option<String> {
    let days = match f {
        Freshness::Day => 2,
        Freshness::Week => 8,
        Freshness::Month => 32,
        Freshness::Any => return None,
    };
    Some(
        (Utc::now() - ChronoDuration::days(days))
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// Extract trailing country name into ISO 3166-1 alpha-2 code for `/api/public/v1/places`.
fn extract_country_filter(raw: &str) -> (String, Option<&'static str>) {
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.len() < 2 {
        return (raw.trim().to_string(), None);
    }
    let last = words
        .last()
        .unwrap()
        .trim_matches(|c: char| !c.is_alphanumeric());
    let iso = match last.to_lowercase().as_str() {
        "españa" | "espana" | "spain" => Some("ES"),
        "italia" | "italy" => Some("IT"),
        "france" | "francia" => Some("FR"),
        "germany" | "alemania" | "deutschland" => Some("DE"),
        "portugal" => Some("PT"),
        "uk" | "britain" | "scotland" | "escocia" | "england" | "wales" => Some("GB"),
        "usa" => Some("US"),
        "japan" | "japón" | "japon" | "日本" => Some("JP"),
        "netherlands" | "holanda" => Some("NL"),
        "switzerland" | "suiza" | "schweiz" => Some("CH"),
        "austria" | "österreich" => Some("AT"),
        "greece" | "grecia" => Some("GR"),
        "mexico" | "méxico" => Some("MX"),
        "argentina" => Some("AR"),
        "colombia" => Some("CO"),
        _ => None,
    };
    if iso.is_some() {
        (words[..words.len() - 1].join(" "), iso)
    } else {
        (raw.trim().to_string(), None)
    }
}

fn parse_ourrs_hits(body: &Value, near: Option<GeoNear>) -> Vec<RawHit> {
    let root = body.get("data").unwrap_or(body);
    let arr = root
        .get("hits")
        .or_else(|| root.get("results"))
        .or_else(|| root.get("documents"))
        .and_then(Value::as_array);
    let Some(items) = arr else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in items {
        let obj = item
            .get("fields")
            .or_else(|| item.get("document"))
            .or_else(|| item.get("entity"))
            .unwrap_or(item);

        let url = pick_str(
            obj,
            item,
            &[
                "url",
                "website",
                "canonical_url",
                "source_url",
                "page_url",
                "main_url",
                "same_as",
            ],
        );
        let Some(url) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            continue;
        };

        let title = pick_str(obj, item, &["title", "name", "headline", "host"])
            .map(|s| strip_hi_tags(&s))
            .unwrap_or_else(|| url.clone());

        let mut snippet_parts: Vec<String> = Vec::new();
        if let Some(s) = pick_str(
            obj,
            item,
            &[
                "description_snippet",
                "content_snippet",
                "snippet",
                "description",
                "summary",
                "text_snippet",
                "text",
                "abstract",
                "content_preview",
            ],
        ) {
            let clean = strip_hi_tags(&s);
            if !clean.is_empty() {
                snippet_parts.push(clean.chars().take(360).collect());
            }
        }

        // Enrich place entity hits with structured address/coords/hours/phone from OURRS `spatial`
        let mut meta = Vec::new();
        let mut address_opt: Option<String> = None;
        if let Some(addr_obj) = obj.get("spatial").and_then(|s| s.get("primary_address")) {
            let mut addr_parts = Vec::new();
            for k in [
                "street_address",
                "postal_code",
                "address_locality",
                "address_country",
            ] {
                if let Some(v) = addr_obj.get(k).and_then(Value::as_str).map(str::trim) {
                    if !v.is_empty() {
                        addr_parts.push(v.to_string());
                    }
                }
            }
            if !addr_parts.is_empty() {
                let joined = addr_parts.join(", ");
                meta.push(joined.clone());
                address_opt = Some(joined);
            }
        } else {
            let mut parts = Vec::new();
            if let Some(addr) = pick_str(
                obj,
                item,
                &["address", "street_address", "formatted_address"],
            ) {
                parts.push(addr);
            }
            if let Some(loc) =
                pick_str(obj, item, &["spatial_address_locality", "locality", "city"])
            {
                parts.push(loc);
            }
            if let Some(cc) = pick_str(
                obj,
                item,
                &["spatial_address_country", "country", "country_code"],
            ) {
                parts.push(cc);
            }
            if !parts.is_empty() {
                let joined = parts.join(", ");
                meta.push(joined.clone());
                address_opt = Some(joined);
            }
        }

        let mut lat_opt = None;
        let mut lon_opt = None;
        let mut dist_opt = None;
        if let Some(loc) = obj
            .get("spatial")
            .and_then(|s| s.get("primary_location"))
            .or_else(|| obj.get("geo_position"))
        {
            let lat = loc
                .get("latitude")
                .or_else(|| loc.get("lat"))
                .and_then(Value::as_f64);
            let lon = loc
                .get("longitude")
                .or_else(|| loc.get("lng"))
                .and_then(Value::as_f64);
            if let (Some(la), Some(lo)) = (lat, lon) {
                if let Some(n) = near {
                    let d = n.distance_km(la, lo);
                    if d > n.clamped_radius_km() {
                        continue;
                    }
                    dist_opt = Some((d * 100.0).round() / 100.0);
                }
                lat_opt = Some(la);
                lon_opt = Some(lo);
                meta.push(format!("Coords: {la:.6}, {lo:.6}"));
            }
        }
        let hours_opt = pick_str(obj, item, &["opening_hours", "hours"]);
        if let Some(hours) = &hours_opt {
            meta.push(format!("Hours: {hours}"));
        }
        let phone_opt = pick_str(obj, item, &["telephone", "phone"]);
        if let Some(phone) = &phone_opt {
            meta.push(format!("Phone: {phone}"));
        }
        if !meta.is_empty() {
            snippet_parts.push(meta.join(" | "));
        }

        let place_meta = PlaceMetadata {
            website: pick_str(obj, item, &["website"]),
            opening_hours: hours_opt,
            phone: phone_opt,
            address: address_opt,
            wikidata: None,
            wikipedia: None,
            osm_url: None,
            lat: lat_opt,
            lon: lon_opt,
            distance_km: dist_opt,
            images: Vec::new(),
        };

        let published_at = pick_str(
            obj,
            item,
            &[
                "published_at",
                "published",
                "date_published",
                "date",
                "modified_at",
            ],
        )
        .and_then(|d| parse_date_loose(&d));

        out.push(RawHit {
            url,
            title: title.chars().take(200).collect(),
            snippet: snippet_parts.join(" | ").chars().take(500).collect(),
            published_at,
            social: None,
            place: (!place_meta.is_empty()).then_some(place_meta),
        });
    }
    out
}

fn strip_hi_tags(s: &str) -> String {
    s.replace("<hi>", "")
        .replace("</hi>", "")
        .replace("<sep />", " … ")
        .replace("<sep/>", " … ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn pick_str(primary: &Value, fallback: &Value, keys: &[&str]) -> Option<String> {
    for &k in keys {
        for src in [primary, fallback] {
            if let Some(v) = src.get(k) {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                } else if let Some(arr) = v.as_array() {
                    if let Some(s) = arr.first().and_then(Value::as_str) {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn parse_date_loose(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Some(day) = s.get(..10) {
        let iso = format!("{day}T00:00:00Z");
        if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_any_script_are_read_or_skipped() {
        let day = |s| parse_date_loose(s).map(|date| date.to_rfc3339());
        assert_eq!(day("2026年12月24日"), None);
        assert_eq!(day("2026-12"), None);
        let expected = Some("2026-12-24T00:00:00+00:00".to_owned());
        assert_eq!(day("2026-12-24"), expected);
        assert_eq!(day("2026-12-24（木）"), expected);
    }

    #[test]
    fn general_queries_drop_function_words_and_require_capitalised_words() {
        // The rewrites replayed in the 2026-12-11 bench (80 general queries).
        let cases = [
            (
                "best hiking trails in the Dolomites",
                "hiking trails +Dolomites",
            ),
            ("how does a heat pump work", "heat pump work"),
            ("history of the Ottoman empire", "history +Ottoman empire"),
            (
                "elecciones generales españa 2027 encuestas",
                "elecciones generales españa 2027 encuestas",
            ),
            (
                "rust async runtime comparison tokio",
                "rust async runtime comparison tokio",
            ),
            (
                "mejores restaurantes de ramen en Tokio",
                "restaurantes ramen +Tokio",
            ),
            ("what causes northern lights", "causes northern lights"),
            (
                "Lisbon public transport card",
                "+Lisbon public transport card",
            ),
            (
                "climate change effects on coral reefs",
                "climate change effects coral reefs",
            ),
            (
                "receta paella valenciana original",
                "receta paella valenciana original",
            ),
            ("Kyoto temples free entry", "+Kyoto temples free entry"),
            ("sourdough starter not rising", "sourdough starter rising"),
            (
                "cómo funciona la hipoteca variable",
                "funciona hipoteca variable",
            ),
            (
                "best budget mechanical keyboard 2026",
                "budget mechanical keyboard 2026",
            ),
            (
                "symptoms of vitamin D deficiency",
                "symptoms vitamin D deficiency",
            ),
            (
                "Roman aqueduct of Segovia construction",
                "+Roman aqueduct +Segovia construction",
            ),
            (
                "how to renew spanish passport abroad",
                "renew spanish passport abroad",
            ),
            (
                "impressionism vs post-impressionism",
                "impressionism post-impressionism",
            ),
            (
                "electric car battery recycling",
                "electric car battery recycling",
            ),
            ("qué ver en Oporto en dos días", "+Oporto días"),
            (
                "how to get from Naples to the Amalfi coast",
                "get +Naples +Amalfi coast",
            ),
            (
                "Alhambra tickets sold out what to do",
                "+Alhambra tickets sold out",
            ),
            (
                "best time to visit Iceland for whales",
                "time visit +Iceland whales",
            ),
            (
                "Japan Rail Pass worth it 2026",
                "+Japan +Rail +Pass worth 2026",
            ),
            (
                "Camino de Santiago francés etapas",
                "+Camino +Santiago francés etapas",
            ),
            (
                "dónde comer en San Sebastián pintxos",
                "comer +San +Sebastián pintxos",
            ),
            ("qué hacer en Lisboa con niños", "+Lisboa niños"),
            (
                "Mont Saint-Michel tides schedule",
                "+Mont +Saint-Michel tides schedule",
            ),
            (
                "Sintra palaces which one to visit",
                "+Sintra palaces one visit",
            ),
            (
                "Cinque Terre hiking path closed",
                "+Cinque +Terre hiking path closed",
            ),
            (
                "horario Museo del Prado gratis",
                "horario +Museo +Prado gratis",
            ),
            (
                "Berlin Wall memorial history",
                "+Berlin +Wall memorial history",
            ),
            (
                "how do vaccines train the immune system",
                "vaccines train immune system",
            ),
            (
                "causes of the 2008 financial crisis",
                "causes 2008 financial crisis",
            ),
            ("what is quantitative easing", "quantitative easing"),
            ("how does photosynthesis work", "photosynthesis work"),
            ("fall of the Berlin Wall 1989", "fall +Berlin +Wall 1989"),
            ("Battle of Lepanto 1571", "+Battle +Lepanto 1571"),
            ("who built Machu Picchu", "built +Machu +Picchu"),
            (
                "síntomas de la gripe aviar en humanos",
                "síntomas gripe aviar humanos",
            ),
            ("cómo se forma un huracán", "forma huracán"),
            ("historia de la Reconquista", "historia +Reconquista"),
            ("qué es la inflación subyacente", "inflación subyacente"),
            ("how to fix a leaking tap", "fix leaking tap"),
            (
                "how to remove rust from cast iron pan",
                "remove rust cast iron pan",
            ),
            (
                "best way to learn Japanese kanji",
                "way learn +Japanese kanji",
            ),
            ("postgres vacuum explained", "postgres vacuum explained"),
            (
                "kubernetes pod crashloopbackoff fix",
                "kubernetes pod crashloopbackoff fix",
            ),
            (
                "python asyncio gather vs wait",
                "python asyncio gather wait",
            ),
            (
                "difference between TCP and UDP",
                "difference between +TCP +UDP",
            ),
            ("how does git rebase work", "git rebase work"),
            (
                "WebAssembly use cases outside the browser",
                "+WebAssembly use cases outside browser",
            ),
            (
                "SQLite WAL mode concurrency",
                "+SQLite +WAL mode concurrency",
            ),
            (
                "React server components explained",
                "+React server components explained",
            ),
            (
                "benefits of intermittent fasting evidence",
                "benefits intermittent fasting evidence",
            ),
            (
                "how much protein per day to build muscle",
                "much protein day build muscle",
            ),
            (
                "magnesium supplement sleep evidence",
                "magnesium supplement sleep evidence",
            ),
            ("plantar fasciitis stretches", "plantar fasciitis stretches"),
            (
                "James Webb telescope discoveries",
                "+James +Webb telescope discoveries",
            ),
            ("how do black holes evaporate", "black holes evaporate"),
            ("CRISPR gene editing ethics", "+CRISPR gene editing ethics"),
            (
                "microplastics in drinking water health",
                "microplastics drinking water health",
            ),
            (
                "Great Barrier Reef bleaching 2024",
                "+Great +Barrier +Reef bleaching 2024",
            ),
            ("how to grow tomatoes on a balcony", "grow tomatoes balcony"),
            (
                "olive oil harvest Spain prices",
                "olive oil harvest +Spain prices",
            ),
            (
                "best electric bike for commuting",
                "electric bike commuting",
            ),
            ("how to choose a road bike size", "choose road bike size"),
            ("tapas typiques espagnoles", "tapas typiques espagnoles"),
            ("que voir à Séville en deux jours", "+Séville deux jours"),
            ("histoire de la tour Eiffel", "histoire tour +Eiffel"),
            (
                "Neuschwanstein Schloss Tickets",
                "+Neuschwanstein +Schloss +Tickets",
            ),
            ("beste Wanderwege Schwarzwald", "+Wanderwege +Schwarzwald"),
            ("o que visitar no Porto", "visitar +Porto"),
            (
                "melhor época para visitar os Açores",
                "época visitar +Açores",
            ),
            (
                "Gaudí Casa Batlló vs Casa Milà",
                "+Gaudí +Casa +Batlló +Casa +Milà",
            ),
            (
                "Prague old town astronomical clock",
                "+Prague old town astronomical clock",
            ),
            (
                "Venice acqua alta MOSE barrier",
                "+Venice acqua alta +MOSE barrier",
            ),
            (
                "Dubrovnik city walls ticket price",
                "+Dubrovnik city walls ticket price",
            ),
            (
                "Istanbul Hagia Sophia entry rules",
                "+Istanbul +Hagia +Sophia entry rules",
            ),
            (
                "Marrakech medina souks tips",
                "+Marrakech medina souks tips",
            ),
        ];
        let mismatches: Vec<_> = cases
            .iter()
            .filter(|(q, want)| format_ourrs_general_query(q) != *want)
            .map(|(q, want)| {
                format!(
                    "{q:?}: got {:?}, want {want:?}",
                    format_ourrs_general_query(q)
                )
            })
            .collect();
        assert!(
            mismatches.is_empty(),
            "{}",
            mismatches.join(
                "
"
            )
        );
        assert_eq!(
            format_ourrs_general_query("how to"),
            "how to",
            "nothing left: raw query"
        );
    }

    #[test]
    fn formats_places_queries_with_locality_requirement() {
        assert_eq!(
            format_ourrs_places_query("Hola Coffee Roastery Madrid España"),
            "Hola Coffee Roastery +Madrid"
        );
        assert_eq!(
            format_ourrs_places_query("Tramariglio Alghero l'Alguer/Alghero"),
            "+Tramariglio +Alghero"
        );
    }

    #[test]
    fn extracts_country_iso_for_places() {
        assert_eq!(
            extract_country_filter("Hola Coffee Madrid España"),
            ("Hola Coffee Madrid".to_string(), Some("ES"))
        );
        assert_eq!(
            extract_country_filter("Parrocchia di Zianigo Mirano Italia"),
            ("Parrocchia di Zianigo Mirano".to_string(), Some("IT"))
        );
        assert_eq!(
            extract_country_filter("renewable energy"),
            ("renewable energy".to_string(), None)
        );
    }

    #[test]
    fn parses_flat_and_nested_ourrs_hits() {
        let sample = json!({
            "ok": true,
            "data": {
                "hits": [
                    {
                        "url": "https://hola.coffee/pages/cafeterias",
                        "title": "Cafeterías <hi>Hola Coffee</hi> Madrid",
                        "description_snippet": "Especialidad en <hi>Madrid</hi>",
                        "published_at": "2026-03-10"
                    },
                    {
                        "url": "https://parrocchia.zianigo.it/",
                        "name": "Parrocchia di Zianigo",
                        "spatial": {
                            "primary_address": {
                                "address_locality": "Mirano",
                                "address_country": "IT"
                            },
                            "primary_location": {
                                "latitude": 45.505,
                                "longitude": 12.077
                            }
                        }
                    }
                ]
            }
        });
        let hits = parse_ourrs_hits(&sample, None);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].url, "https://hola.coffee/pages/cafeterias");
        assert_eq!(hits[0].title, "Cafeterías Hola Coffee Madrid");
        assert!(!hits[0].snippet.contains("<hi>"));
        assert!(hits[0].published_at.is_some());
        assert_eq!(hits[1].url, "https://parrocchia.zianigo.it/");
        assert!(hits[1].snippet.contains("Mirano"));
        assert!(hits[1].snippet.contains("45.505000"));
        assert_eq!(hits[1].place.as_ref().and_then(|p| p.lat), Some(45.505));
    }

    #[test]
    fn detects_script_languages_for_ourrs() {
        assert_eq!(
            detect_ourrs_languages("Mount Myojo 糸魚川市", "ja", false),
            Some(vec!["ja".to_string(), "en".to_string()])
        );
        assert_eq!(
            detect_ourrs_languages("明星山 糸魚川市", "ja", false),
            Some(vec!["ja".to_string()])
        );
        assert_eq!(
            detect_ourrs_languages("Hola Coffee Madrid", "es", false),
            None
        );
        assert_eq!(
            detect_ourrs_languages("Hola Coffee Madrid", "es", true),
            Some(vec!["es".to_string()])
        );
    }
}
