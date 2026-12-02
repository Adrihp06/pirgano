use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use krill_core::{KrillError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

/// OpenStreetMap Nominatim provider (ODbL open data, zero API keys, strict 1 req/s politeness).
/// Resolves real local POIs, businesses, parks, monuments, addresses, opening_hours, and
/// surfaces the POI's official `website` tag directly so `web_research` can fetch it!
pub struct OsmNominatimProvider {
    client: Client,
    limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
}

impl OsmNominatimProvider {
    pub fn new(client: Client) -> Self {
        // Nominatim Usage Policy: max 1 request per second.
        let quota = Quota::with_period(Duration::from_millis(1_100))
            .expect("valid period")
            .allow_burst(NonZeroU32::new(1).unwrap());
        Self {
            client,
            limiter: Arc::new(RateLimiter::direct(quota)),
        }
    }
}

#[derive(Deserialize)]
struct NominatimPlace {
    #[serde(default)]
    osm_type: Option<String>,
    #[serde(default)]
    osm_id: Option<u64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(rename = "type", default)]
    place_type: Option<String>,
    #[serde(default)]
    lat: Option<String>,
    #[serde(default)]
    lon: Option<String>,
    #[serde(default)]
    extratags: Option<HashMap<String, String>>,
}

#[async_trait]
impl SearchProvider for OsmNominatimProvider {
    fn name(&self) -> &'static str {
        "osm"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if self.limiter.check().is_err() {
            return Err(KrillError::Provider {
                provider: "osm".into(),
                message: "paced: skipped non-blocking to preserve latency".into(),
            });
        }

        let limit = q.limit.clamp(1, 8).to_string();
        let resp = self
            .client
            .get("https://nominatim.openstreetmap.org/search")
            .header("Accept-Language", &q.lang)
            .query(&[
                ("q", q.query.as_str()),
                ("format", "jsonv2"),
                ("extratags", "1"),
                ("addressdetails", "1"),
                ("limit", limit.as_str()),
            ])
            .send()
            .await
            .map_err(|e| KrillError::Provider {
                provider: "osm".into(),
                message: e.to_string(),
            })?;

        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(KrillError::Provider {
                provider: "osm".into(),
                message: "rate_limited HTTP 429".into(),
            });
        }
        if !status.is_success() {
            return Err(KrillError::Provider {
                provider: "osm".into(),
                message: format!("HTTP {status}"),
            });
        }

        let places: Vec<NominatimPlace> = resp.json().await.map_err(|e| KrillError::Provider {
            provider: "osm".into(),
            message: format!("decode json: {e}"),
        })?;

        let mut hits = Vec::new();
        for p in places {
            let tags = p.extratags.unwrap_or_default();
            let official_web = tags
                .get("website")
                .or_else(|| tags.get("contact:website"))
                .or_else(|| tags.get("url"))
                .and_then(|u| normalize_web_tag(u));

            let osm_url = match (p.osm_type.as_deref(), p.osm_id) {
                (Some(t), Some(id)) => format!("https://www.openstreetmap.org/{t}/{id}"),
                _ => continue,
            };

            let title = p
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| {
                    p.display_name
                        .split(',')
                        .next()
                        .unwrap_or(&p.display_name)
                        .trim()
                        .to_string()
                });

            let mut details = vec![p.display_name.clone()];
            if let (Some(cat), Some(pt)) = (&p.category, &p.place_type) {
                details.push(format!("Type: {cat}/{pt}"));
            }
            if let Some(hours) = tags.get("opening_hours") {
                details.push(format!("Hours: {hours}"));
            }
            if let Some(phone) = tags.get("phone").or_else(|| tags.get("contact:phone")) {
                details.push(format!("Phone: {phone}"));
            }
            if let Some(cuisine) = tags.get("cuisine") {
                details.push(format!("Cuisine: {cuisine}"));
            }
            if let Some(wc) = tags.get("wheelchair") {
                details.push(format!("Wheelchair: {wc}"));
            }
            if let (Some(lat), Some(lon)) = (&p.lat, &p.lon) {
                details.push(format!("Coords: {lat}, {lon}"));
            }
            if let Some(web) = &official_web {
                details.push(format!("Official website: {web}"));
            }

            let url = official_web.unwrap_or(osm_url);
            hits.push(RawHit {
                url,
                title,
                snippet: details.join(" | "),
                published_at: None,
            });
        }

        Ok(hits)
    }
}

fn normalize_web_tag(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        Some(s.to_string())
    } else if s.contains('.') && !s.contains(' ') {
        Some(format!("https://{s}"))
    } else {
        None
    }
}
