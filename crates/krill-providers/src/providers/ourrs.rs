use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use krill_core::config::OurrsConfig;
use krill_core::{Freshness, KrillError, Result, SearchCategory};
use reqwest::Client;
use serde_json::{Value, json};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

/// OURRS (OpenWebIndex Universal Research Retrieval System — University of Passau / OpenWebSearch.eu).
/// Searches 1.4B+ web pages, 1.2B+ entities, and 33.6M+ sites from the European Open Web Index
/// via `POST /api/public/v1/search` and (for Places) `POST /api/public/v1/places`.
///
/// Supports OURRS native query syntax directly: `"exact phrase"`, `+required`, `-excluded`,
/// `title:value`, `host:domain.tld`.
pub struct OurrsProvider {
    client: Client,
    cfg: OurrsConfig,
    limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
}

impl OurrsProvider {
    pub fn new(client: Client, cfg: OurrsConfig) -> Self {
        // OURRS free developer keys allow 100 req/min (~1.66/s). Keep safe headroom with burst.
        let quota = Quota::with_period(Duration::from_millis(650))
            .expect("valid period")
            .allow_burst(NonZeroU32::new(8).unwrap());
        Self {
            client,
            cfg,
            limiter: Arc::new(RateLimiter::direct(quota)),
        }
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

        Ok(parse_ourrs_hits(&body))
    }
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
        "uk" | "britain" => Some("GB"),
        "usa" => Some("US"),
        "japan" | "japón" | "japon" => Some("JP"),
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

fn parse_ourrs_hits(body: &Value) -> Vec<RawHit> {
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
                meta.push(addr_parts.join(", "));
            }
        } else {
            if let Some(addr) =
                pick_str(obj, item, &["address", "street_address", "formatted_address"])
            {
                meta.push(addr);
            }
            if let Some(loc) =
                pick_str(obj, item, &["spatial_address_locality", "locality", "city"])
            {
                meta.push(loc);
            }
            if let Some(cc) =
                pick_str(obj, item, &["spatial_address_country", "country", "country_code"])
            {
                meta.push(cc);
            }
        }

        if let Some(loc) = obj
            .get("spatial")
            .and_then(|s| s.get("primary_location"))
            .or_else(|| obj.get("geo_position"))
        {
            let lat = loc.get("latitude").or_else(|| loc.get("lat")).and_then(Value::as_f64);
            let lon = loc.get("longitude").or_else(|| loc.get("lng")).and_then(Value::as_f64);
            if let (Some(la), Some(lo)) = (lat, lon) {
                meta.push(format!("Coords: {la:.6}, {lo:.6}"));
            }
        }
        if let Some(hours) = pick_str(obj, item, &["opening_hours", "hours"]) {
            meta.push(format!("Hours: {hours}"));
        }
        if let Some(phone) = pick_str(obj, item, &["telephone", "phone"]) {
            meta.push(format!("Phone: {phone}"));
        }
        if !meta.is_empty() {
            snippet_parts.push(meta.join(" | "));
        }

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
        let hits = parse_ourrs_hits(&sample);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].url, "https://hola.coffee/pages/cafeterias");
        assert_eq!(hits[0].title, "Cafeterías Hola Coffee Madrid");
        assert!(!hits[0].snippet.contains("<hi>"));
        assert!(hits[0].published_at.is_some());
        assert_eq!(hits[1].url, "https://parrocchia.zianigo.it/");
        assert!(hits[1].snippet.contains("Mirano"));
        assert!(hits[1].snippet.contains("45.505000"));
    }
}
