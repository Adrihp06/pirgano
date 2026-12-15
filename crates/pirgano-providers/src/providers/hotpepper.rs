use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::config::HotPepperConfig;
use pirgano_core::{GeoNear, PirganoError, PlaceMetadata, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Recruit HotPepper Gourmet official API (`https://webservice.recruit.co.jp/hotpepper/gourmet/v1/`).
/// 100% legal, 0 EUR with a free Recruit API key (`HOTPEPPER_API_KEY` or
/// `~/.config/pirgano/secrets/hotpepper.key`; attribution: "Powered by ホットペッパーグルメ Webサービス").
/// Returns verified Japan restaurants/cafes/izakayas with exact coords, opening hours (`open`),
/// closed days (`close`), descriptions (`catch`), and `*.owst.jp` / HotPepper URLs.
pub struct HotPepperProvider {
    client: Client,
    cfg: HotPepperConfig,
}

impl HotPepperProvider {
    pub fn new(client: Client, cfg: HotPepperConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Deserialize)]
struct HpResp {
    results: Option<HpResults>,
}

#[derive(Deserialize)]
struct HpResults {
    #[serde(default)]
    shop: Vec<HpShop>,
}

#[derive(Deserialize)]
struct HpShop {
    #[serde(default)]
    name: String,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lng: Option<f64>,
    #[serde(default)]
    open: Option<String>,
    #[serde(default)]
    close: Option<String>,
    #[serde(default)]
    catch: Option<String>,
    #[serde(default)]
    genre: Option<HpNamed>,
    #[serde(default)]
    urls: Option<HpUrls>,
}

#[derive(Deserialize)]
struct HpNamed {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct HpUrls {
    #[serde(default)]
    pc: Option<String>,
}

#[async_trait]
impl SearchProvider for HotPepperProvider {
    fn name(&self) -> &'static str {
        "hotpepper"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(api_key) = self
            .cfg
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        else {
            return Ok(Vec::new());
        };
        if !is_in_japan(&q.query, q.near) {
            return Ok(Vec::new());
        }

        let count = q.limit.clamp(1, 8).to_string();
        let mut params: Vec<(&str, String)> = vec![
            ("key", api_key.to_string()),
            ("format", "json".to_string()),
            ("count", count),
        ];
        if let Some(near) = q.near {
            params.push(("lat", format!("{:.6}", near.lat)));
            params.push(("lng", format!("{:.6}", near.lon)));
            let range = if near.clamped_radius_km() <= 0.5 {
                "2" // 500m
            } else if near.clamped_radius_km() <= 1.0 {
                "3" // 1km
            } else {
                "4" // 2km
            };
            params.push(("range", range.to_string()));
        }
        // Pass primary name token as keyword for precision
        if let Some(kw) = q.query.split_whitespace().next() {
            params.push(("keyword", kw.to_string()));
        }

        let fut = async {
            let resp = self
                .client
                .get("https://webservice.recruit.co.jp/hotpepper/gourmet/v1/")
                .query(&params)
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "hotpepper".into(),
                    message: if e.is_timeout() {
                        "timeout".into()
                    } else {
                        "network error".into()
                    },
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "hotpepper".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let body: HpResp = resp.json().await.map_err(|_| PirganoError::Provider {
                provider: "hotpepper".into(),
                message: "decode error".into(),
            })?;
            Ok(map_hotpepper_shops(
                body.results.map(|r| r.shop).unwrap_or_default(),
                q.near,
            ))
        };

        tokio::time::timeout(Duration::from_millis(1_800), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "hotpepper".into(),
                message: "timeout".into(),
            })?
    }
}

fn is_in_japan(query: &str, near: Option<GeoNear>) -> bool {
    if let Some(n) = near {
        return (24.0..=46.0).contains(&n.lat) && (122.0..=146.0).contains(&n.lon);
    }
    query.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        )
    })
}

fn map_hotpepper_shops(shops: Vec<HpShop>, near: Option<GeoNear>) -> Vec<RawHit> {
    let mut out = Vec::new();
    for s in shops {
        let Some(url) = s.urls.and_then(|u| u.pc).filter(|u| !u.trim().is_empty()) else {
            continue;
        };
        if s.name.trim().is_empty() {
            continue;
        }
        let dist_km = match (near, s.lat, s.lng) {
            (Some(n), Some(la), Some(lo)) => Some((n.distance_km(la, lo) * 100.0).round() / 100.0),
            _ => None,
        };
        let mut details = Vec::new();
        if let Some(g) = s.genre.as_ref().filter(|g| !g.name.is_empty()) {
            details.push(g.name.clone());
        }
        if let Some(c) = s.catch.as_deref().filter(|c| !c.trim().is_empty()) {
            details.push(c.trim().to_string());
        }
        if let Some(open) = s.open.as_deref().filter(|o| !o.trim().is_empty()) {
            details.push(format!("Hours: {}", open.trim()));
        }
        if let Some(close) = s.close.as_deref().filter(|c| !c.trim().is_empty()) {
            details.push(format!("Closed: {}", close.trim()));
        }
        if let Some(addr) = s.address.as_deref().filter(|a| !a.trim().is_empty()) {
            details.push(format!("Address: {}", addr.trim()));
        }
        details.push("Powered by ホットペッパーグルメ Webサービス".to_string());

        let meta = PlaceMetadata {
            website: Some(url.clone()),
            opening_hours: s.open.clone(),
            phone: None,
            address: s.address.clone(),
            wikidata: None,
            wikipedia: None,
            osm_url: None,
            lat: s.lat,
            lon: s.lng,
            distance_km: dist_km,
            images: Vec::new(),
        };

        out.push(RawHit {
            url,
            title: s.name.trim().to_string(),
            snippet: details.join(" | "),
            published_at: None,
            social: None,
            place: Some(meta),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hotpepper_shop_with_hours_and_distance() {
        let raw: HpResp = serde_json::from_str(
            r#"{
                "results": {
                    "shop": [{
                        "name": "一富士",
                        "address": "愛知県名古屋市中区...",
                        "lat": 35.1555,
                        "lng": 136.9142,
                        "open": "火～日: 11:30～14:00, 17:00～21:00",
                        "close": "月",
                        "catch": "老舗の和食店",
                        "genre": {"name": "和食"},
                        "urls": {"pc": "https://itihuzi.owst.jp/"}
                    }]
                }
            }"#,
        )
        .unwrap();
        let near = Some(GeoNear {
            lat: 35.15549,
            lon: 136.91421,
            radius_km: 1.0,
        });
        let hits = map_hotpepper_shops(raw.results.unwrap().shop, near);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://itihuzi.owst.jp/");
        assert!(hits[0].place.as_ref().unwrap().opening_hours.is_some());
        assert_eq!(hits[0].place.as_ref().unwrap().distance_km, Some(0.0));
    }
}
