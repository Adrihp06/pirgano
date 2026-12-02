use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use krill_core::config::OurrsConfig;
use krill_core::{Freshness, GeoNear, KrillError, PlaceMetadata, Result, SearchCategory};
use reqwest::Client;
use serde_json::{Value, json};
use std::collections::HashSet;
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
            .ok_or_else(|| KrillError::Provider {
                provider: "ourrs_conversations".into(),
                message: "missing OURRS API key".into(),
            })?;

        if self.limiter.check().is_err() {
            return Err(KrillError::Provider {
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
            .map_err(|e| KrillError::Provider {
                provider: "ourrs_conversations".into(),
                message: format!("request failed: {}", sanitize_reqwest_err(&e)),
            })?;

        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(KrillError::Provider {
                provider: "ourrs_conversations".into(),
                message: "rate_limited HTTP 429".into(),
            });
        }
        if !status.is_success() {
            return Err(KrillError::Provider {
                provider: "ourrs_conversations".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: Value = resp.json().await.map_err(|e| KrillError::Provider {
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
            .ok_or_else(|| KrillError::Provider {
                provider: "ourrs".into(),
                message: "missing OURRS API key".into(),
            })?;

        if self.limiter.check().is_err() {
            return Err(KrillError::Provider {
                provider: "ourrs".into(),
                message: "paced: skipped non-blocking to respect 100 req/min limit".into(),
            });
        }

        // When exact `near` coordinates are provided on a Places query, query authoritative
        // geo-filtered `/api/public/v1/places` in parallel with web `/api/public/v1/search`!
        if q.category == SearchCategory::Places {
            if let Some(near) = q.near {
                let (web_res, geo_places) = tokio::join!(
                    self.search_documents(q, api_key),
                    self.search_places_near(q, api_key, near)
                );
                let mut combined = Vec::new();
                let mut seen = HashSet::new();
                // Geo-verified local places first, then web search results
                for h in geo_places {
                    if seen.insert(h.url.clone()) {
                        combined.push(h);
                    }
                }
                match web_res {
                    Ok(web_hits) => {
                        for h in web_hits {
                            if seen.insert(h.url.clone()) {
                                combined.push(h);
                            }
                        }
                    }
                    Err(e) if combined.is_empty() => return Err(e),
                    Err(_) => {}
                }
                return Ok(combined);
            }
        }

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
        // strip redundant trailing country names, deduplicate slash tokens ("l'Alguer/Alghero"),
        // and prefix the locality token with `+` so OURRS never silently drops the target city.
        let effective_query = if q.category == SearchCategory::Places
            && !has_explicit_ourrs_ops(&q.query)
        {
            format_ourrs_places_query(&q.query)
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
            .map_err(|e| KrillError::Provider {
                provider: "ourrs".into(),
                message: format!("request failed: {}", sanitize_reqwest_err(&e)),
            })?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(KrillError::Provider {
                provider: "ourrs".into(),
                message: format!("auth failed HTTP {status} (check OURRS API key/expiry)"),
            });
        }
        if status.as_u16() == 429 {
            return Err(KrillError::Provider {
                provider: "ourrs".into(),
                message: "rate_limited HTTP 429 (100 req/min)".into(),
            });
        }
        if !status.is_success() {
            return Err(KrillError::Provider {
                provider: "ourrs".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: Value = resp.json().await.map_err(|e| KrillError::Provider {
            provider: "ourrs".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(parse_ourrs_hits(&body, q.near))
    }

    async fn search_places_near(
        &self,
        q: &ProviderQuery,
        api_key: &str,
        near: GeoNear,
    ) -> Vec<RawHit> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/api/public/v1/places");
        let (clean_q, country_iso) = extract_country_filter(&q.query);
        let mut payload = json!({
            "query": clean_q,
            "corpus": self.cfg.corpus,
            "latitude": near.lat,
            "longitude": near.lon,
            "radius_km": near.clamped_radius_km(),
            "sort_by_distance": true,
            "include_guessed": false,
            "limit": q.limit.clamp(1, 8),
            "result_fields": "short",
        });
        if let Some(cc) = country_iso {
            payload["country"] = json!(cc);
        }
        let fut = async {
            let resp = self
                .client
                .post(&url)
                .bearer_auth(api_key)
                .json(&payload)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: Value = resp.json().await.ok()?;
            Some(parse_ourrs_hits(&body, Some(near)))
        };
        tokio::time::timeout(Duration::from_millis(1_200), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }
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
    if tokens.len() == 2 {
        return format!("+{} +{}", tokens[0], tokens[1]);
    }
    if tokens.len() >= 3 {
        if let Some(last) = tokens.last_mut() {
            if last.chars().count() >= 3 {
                *last = format!("+{last}");
            }
        }
    }
    tokens.join(" ")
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
    Some((Utc::now() - ChronoDuration::days(days)).format("%Y-%m-%d").to_string())
}

/// Extract trailing country name into ISO 3166-1 alpha-2 code for `/api/public/v1/places`.
fn extract_country_filter(raw: &str) -> (String, Option<&'static str>) {
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.len() < 2 {
        return (raw.trim().to_string(), None);
    }
    let last = words.last().unwrap().trim_matches(|c: char| !c.is_alphanumeric());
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
        if let Some(addr_obj) = obj
            .get("spatial")
            .and_then(|s| s.get("primary_address"))
        {
            let mut addr_parts = Vec::new();
            for k in ["street_address", "postal_code", "address_locality", "address_country"] {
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
            if let Some(addr) =
                pick_str(obj, item, &["address", "street_address", "formatted_address"])
            {
                parts.push(addr);
            }
            if let Some(loc) =
                pick_str(obj, item, &["spatial_address_locality", "locality", "city"])
            {
                parts.push(loc);
            }
            if let Some(cc) =
                pick_str(obj, item, &["spatial_address_country", "country", "country_code"])
            {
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
            let lat = loc.get("latitude").or_else(|| loc.get("lat")).and_then(Value::as_f64);
            let lon = loc.get("longitude").or_else(|| loc.get("lng")).and_then(Value::as_f64);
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
        };

        let published_at = pick_str(
            obj,
            item,
            &["published_at", "published", "date_published", "date", "modified_at"],
        )
        .and_then(|d| parse_date_loose(&d));

        out.push(RawHit {
            url,
            title: title.chars().take(200).collect(),
            snippet: snippet_parts.join(" | ").chars().take(500).collect(),
            published_at,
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
    if s.len() >= 10 {
        let iso = format!("{}T00:00:00Z", &s[..10]);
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
