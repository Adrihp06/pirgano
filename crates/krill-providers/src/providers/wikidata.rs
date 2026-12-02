use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use krill_core::{KrillError, PlaceMetadata, Result};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

const PATH_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

const COUNTRY_SUFFIXES: &[&str] = &[
    "españa", "espana", "spain", "italia", "italy", "france", "francia", "germany", "alemania",
    "portugal", "japan", "japón", "japon", "uk", "usa",
];

/// Wikidata CC0 open entity search (`wbsearchentities` + `wbgetentities`).
/// Extracts verified official websites (`P856`), coordinates (`P625`), multilingual descriptions,
/// and exact Wikipedia sitelinks for municipalities, museums, monuments, companies, and projects.
pub struct WikidataProvider {
    client: Client,
}

impl WikidataProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct WbSearchResp {
    #[serde(default)]
    search: Vec<WbSearchItem>,
}

#[derive(Deserialize)]
struct WbSearchItem {
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
struct WbEntitiesResp {
    #[serde(default)]
    entities: HashMap<String, Value>,
}

#[async_trait]
impl SearchProvider for WikidataProvider {
    fn name(&self) -> &'static str {
        "wikidata"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = strip_trailing_country(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let lang = normalize_lang(&q.lang);
        let mut items = self.wb_search(&cleaned, &lang, 5).await?;
        if items.is_empty() && lang != "en" {
            items = self.wb_search(&cleaned, "en", 5).await?;
        }
        if items.is_empty() {
            return Ok(Vec::new());
        }

        // Filter out obvious disambiguation/surname/unrelated noise unless explicitly requested
        let filtered: Vec<WbSearchItem> = items
            .into_iter()
            .filter(|item| {
                let desc = item
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                !desc.contains("wikimedia disambiguation")
                    && !desc.contains("página de desambiguación")
                    && !desc.contains("family name")
                    && !desc.contains("apellido")
            })
            .take(q.limit.clamp(1, 4))
            .collect();

        if filtered.is_empty() {
            return Ok(Vec::new());
        }

        let ids: Vec<String> = filtered.iter().map(|i| i.id.clone()).collect();
        let entities = self
            .wb_get_entities(&ids, &lang)
            .await
            .unwrap_or_default();

        let mut hits = Vec::new();
        for item in filtered {
            let entity = entities.get(&item.id);
            let title = item.label.unwrap_or_else(|| item.id.clone());
            let mut details = Vec::new();
            if let Some(desc) = &item.description {
                if !desc.trim().is_empty() {
                    details.push(desc.trim().to_string());
                }
            }
            details.push(format!("Wikidata: {}", item.id));

            let official_web = entity.and_then(extract_p856);
            let coords = entity.and_then(extract_p625);
            let mut dist_km = None;
            if let (Some(near), Some((lat, lon))) = (q.near, coords) {
                let d = near.distance_km(lat, lon);
                if d > near.clamped_radius_km() {
                    continue;
                }
                dist_km = Some((d * 100.0).round() / 100.0);
            }
            if let Some((lat, lon)) = coords {
                details.push(format!("Coords: {lat:.6}, {lon:.6}"));
            }
            let wiki_url = entity.and_then(|e| extract_sitelink_url(e, &lang));

            let place_meta = PlaceMetadata {
                website: official_web.clone(),
                opening_hours: None,
                phone: None,
                address: None,
                wikidata: Some(item.id.clone()),
                wikipedia: wiki_url.clone(),
                osm_url: None,
                lat: coords.map(|(la, _)| la),
                lon: coords.map(|(_, lo)| lo),
                distance_km: dist_km,
            };

            let target_url = if let Some(web) = &official_web {
                details.push(format!("Official website: {web}"));
                web.clone()
            } else if let Some(wurl) = &wiki_url {
                wurl.clone()
            } else {
                format!("https://www.wikidata.org/wiki/{}", item.id)
            };

            hits.push(RawHit {
                url: target_url,
                title: title.clone(),
                snippet: details.join(" | "),
                published_at: None,
                place: (!place_meta.is_empty()).then_some(place_meta),
            });
        }

        Ok(hits)
    }
}

impl WikidataProvider {
    async fn wb_search(&self, query: &str, lang: &str, limit: usize) -> Result<Vec<WbSearchItem>> {
        let fut = async {
            let resp = self
                .client
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbsearchentities"),
                    ("search", query),
                    ("language", lang),
                    ("uselang", lang),
                    ("format", "json"),
                    ("limit", &limit.to_string()),
                ])
                .send()
                .await
                .map_err(|e| KrillError::Provider {
                    provider: "wikidata".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(KrillError::Provider {
                    provider: "wikidata".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let body: WbSearchResp = resp.json().await.map_err(|e| KrillError::Provider {
                provider: "wikidata".into(),
                message: format!("decode: {e}"),
            })?;
            Ok(body.search)
        };

        tokio::time::timeout(Duration::from_millis(850), fut)
            .await
            .map_err(|_| KrillError::Provider {
                provider: "wikidata".into(),
                message: "timeout".into(),
            })?
    }

    async fn wb_get_entities(&self, ids: &[String], lang: &str) -> Option<HashMap<String, Value>> {
        let joined = ids.join("|");
        let langs = if lang == "en" {
            "en".to_string()
        } else {
            format!("{lang}|en")
        };
        let fut = async {
            let resp = self
                .client
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbgetentities"),
                    ("ids", joined.as_str()),
                    ("props", "claims|sitelinks|labels"),
                    ("languages", langs.as_str()),
                    ("format", "json"),
                ])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: WbEntitiesResp = resp.json().await.ok()?;
            Some(body.entities)
        };
        tokio::time::timeout(Duration::from_millis(850), fut)
            .await
            .ok()
            .flatten()
    }
}

fn normalize_lang(lang: &str) -> String {
    let l = lang.trim().to_ascii_lowercase();
    if l.len() == 2 && l.chars().all(|c| c.is_ascii_alphabetic()) {
        l
    } else {
        "en".to_string()
    }
}

fn strip_trailing_country(raw: &str) -> String {
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.len() >= 2
        && COUNTRY_SUFFIXES
            .iter()
            .any(|c| words.last().unwrap().eq_ignore_ascii_case(c))
    {
        words[..words.len() - 1].join(" ")
    } else {
        raw.trim().to_string()
    }
}

/// Extract Wikidata P856 (official website) URL.
fn extract_p856(entity: &Value) -> Option<String> {
    let claims = entity.get("claims")?.get("P856")?.as_array()?;
    for c in claims {
        if let Some(u) = c
            .get("mainsnak")
            .and_then(|m| m.get("datavalue"))
            .and_then(|d| d.get("value"))
            .and_then(Value::as_str)
        {
            let trimmed = u.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Extract Wikidata P625 (coordinate location).
fn extract_p625(entity: &Value) -> Option<(f64, f64)> {
    let claim = entity.get("claims")?.get("P625")?.as_array()?.first()?;
    let val = claim.get("mainsnak")?.get("datavalue")?.get("value")?;
    let lat = val.get("latitude")?.as_f64()?;
    let lon = val.get("longitude")?.as_f64()?;
    Some((lat, lon))
}

fn extract_sitelink_url(entity: &Value, lang: &str) -> Option<String> {
    let sitelinks = entity.get("sitelinks")?.as_object()?;
    let preferred = [format!("{lang}wiki"), "enwiki".to_string()];
    for key in &preferred {
        if let Some(title) = sitelinks
            .get(key)
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
        {
            let wlang = key.trim_end_matches("wiki");
            let slug = utf8_percent_encode(&title.replace(' ', "_"), PATH_SET).to_string();
            return Some(format!("https://{wlang}.wikipedia.org/wiki/{slug}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_p856_p625_and_sitelink() {
        let entity = json!({
            "claims": {
                "P856": [{"mainsnak": {"datavalue": {"value": "https://www.museodelprado.es/"}}}],
                "P625": [{"mainsnak": {"datavalue": {"value": {"latitude": 40.4138, "longitude": -3.6921}}}}]
            },
            "sitelinks": {
                "eswiki": {"title": "Museo del Prado"}
            }
        });
        assert_eq!(
            extract_p856(&entity).as_deref(),
            Some("https://www.museodelprado.es/")
        );
        assert_eq!(extract_p625(&entity), Some((40.4138, -3.6921)));
        assert_eq!(
            extract_sitelink_url(&entity, "es").as_deref(),
            Some("https://es.wikipedia.org/wiki/Museo_del_Prado")
        );
    }
}
