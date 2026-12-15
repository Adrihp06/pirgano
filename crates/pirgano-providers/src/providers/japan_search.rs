use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::{GeoNear, PlaceMetadata, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

/// Japan Search official fast Elasticsearch REST API (`https://jpsearch.go.jp/api/item/search/jps-cross`,
/// 0 EUR, zero API key). Searches 30M+ Japanese cultural heritage items, shrines, temples, gardens,
/// and museum archives with exact coordinates (`lat`/`lon`) and portal links.
/// Automatically skips non-Japan queries in 0 ms.
pub struct JapanSearchProvider {
    client: Client,
}

impl JapanSearchProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct JpsResp {
    #[serde(default)]
    list: Vec<JpsItem>,
}

#[derive(Deserialize)]
struct JpsItem {
    #[serde(default)]
    common: Option<JpsCommon>,
}

#[derive(Deserialize)]
struct JpsCommon {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(rename = "linkUrl", default)]
    link_url: Option<String>,
    #[serde(default)]
    database: Option<String>,
    #[serde(default)]
    coordinates: Option<JpsCoords>,
}

#[derive(Deserialize)]
struct JpsCoords {
    lat: f64,
    lon: f64,
}

#[async_trait]
impl SearchProvider for JapanSearchProvider {
    fn name(&self) -> &'static str {
        "japan_search"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if !is_japan_query(&q.query, q.near) {
            return Ok(Vec::new());
        }
        let Some(keyword) = extract_jp_search_term(&q.query) else {
            return Ok(Vec::new());
        };
        let size = q.limit.clamp(1, 5).to_string();

        let fut = async {
            let resp = self
                .client
                .get("https://jpsearch.go.jp/api/item/search/jps-cross")
                .header("Accept", "application/json")
                .query(&[("keyword", keyword.as_str()), ("size", size.as_str())])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: JpsResp = resp.json().await.ok()?;
            Some(map_jps_items(body.list, q.near))
        };

        Ok(tokio::time::timeout(Duration::from_millis(1_500), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default())
    }
}

fn is_japan_query(query: &str, near: Option<GeoNear>) -> bool {
    if let Some(n) = near {
        if (24.0..=46.0).contains(&n.lat) && (122.0..=146.0).contains(&n.lon) {
            return true;
        }
    }
    query.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        )
    })
}

fn extract_jp_search_term(query: &str) -> Option<String> {
    for tok in query.split_whitespace() {
        let clean: String = tok
            .chars()
            .filter(|c| !matches!(c, '"' | '+' | '-' | '(' | ')' | ',' | '.'))
            .collect();
        let has_jp = clean.chars().any(|c| {
            matches!(
                c as u32,
                0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
            )
        });
        if has_jp && clean.chars().count() >= 2 {
            let chars: Vec<char> = clean.chars().collect();
            if chars.len() >= 4 {
                return Some(chars[..2].iter().collect());
            }
            return Some(clean);
        }
    }
    None
}

fn map_jps_items(items: Vec<JpsItem>, near: Option<GeoNear>) -> Vec<RawHit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(c) = item.common else {
            continue;
        };
        let title = c.title.trim();
        if title.is_empty() {
            continue;
        }
        let url = c
            .link_url
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .unwrap_or_else(|| format!("https://jpsearch.go.jp/item/{}", c.id));
        if !seen.insert(url.clone()) {
            continue;
        }
        let (lat, lon, dist_km) = match (near, c.coordinates) {
            (Some(n), Some(co)) => {
                let d = n.distance_km(co.lat, co.lon);
                if d > n.clamped_radius_km() {
                    continue;
                }
                (
                    Some(co.lat),
                    Some(co.lon),
                    Some((d * 100.0).round() / 100.0),
                )
            }
            (None, Some(co)) => (Some(co.lat), Some(co.lon), None),
            _ => (None, None, None),
        };
        let mut details = vec!["Japan Search Cultural Heritage".to_string()];
        if let Some(db) = c.database.as_deref().filter(|s| !s.is_empty()) {
            details.push(format!("Collection: {db}"));
        }
        if let (Some(la), Some(lo)) = (lat, lon) {
            details.push(format!("Coords: {la:.6}, {lo:.6}"));
        }
        let place = (lat.is_some()).then(|| PlaceMetadata {
            lat,
            lon,
            distance_km: dist_km,
            ..Default::default()
        });
        out.push(RawHit {
            url,
            title: title.to_string(),
            snippet: details.join(" | "),
            published_at: None,
            social: None,
            place,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_japan_and_parses_jps_cross_items() {
        assert!(is_japan_query("梅宮神苑 京都市", None));
        assert!(!is_japan_query("Hola Coffee Madrid", None));
        assert_eq!(
            extract_jp_search_term("梅宮神苑 京都市").as_deref(),
            Some("梅宮")
        );

        let resp: JpsResp = serde_json::from_str(
            r#"{"list":[{"common":{"id":"arc-1","title":"梅宮大社本殿","linkUrl":"https://www.dh-jac.net/item/1","database":"arc_photodb","coordinates":{"lat":35.0041,"lon":135.6949}}}]}"#,
        )
        .unwrap();
        let near = Some(GeoNear {
            lat: 35.00374,
            lon: 135.69508,
            radius_km: 5.0,
        });
        let hits = map_jps_items(resp.list, near);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://www.dh-jac.net/item/1");
        assert!(hits[0].place.as_ref().unwrap().distance_km.unwrap() < 0.1);
    }
}
