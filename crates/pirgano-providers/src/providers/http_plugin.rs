use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::config::HttpPluginConfig;
use pirgano_core::{PirganoError, PlaceMetadata, Result, SearchCategory};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Declarative extensible HTTP plugin provider configured via `providers.http_plugins` in
/// `config.toml` (or `PIRGANO_PLUGIN_URL`). Allows plugging local lakehouses (e.g. DuckDB over
/// WDC Schema.org / Historic Environment Scotland / ArCo) directly into pirgano's RRF fusion,
/// `entity_match`, and `web_fetch` pipeline without modifying pirgano's source code.
pub struct HttpPluginProvider {
    client: Client,
    cfg: HttpPluginConfig,
    static_name: &'static str,
}

impl HttpPluginProvider {
    pub fn new(client: Client, cfg: HttpPluginConfig) -> Self {
        let name = if cfg.name.trim().is_empty() {
            "http_plugin".to_string()
        } else {
            cfg.name.trim().to_ascii_lowercase()
        };
        // Small bounded set of user-configured plugins at startup.
        let static_name: &'static str = Box::leak(name.into_boxed_str());
        Self {
            client,
            cfg,
            static_name,
        }
    }

    fn matches_category(&self, cat: SearchCategory) -> bool {
        if self.cfg.categories.is_empty()
            || matches!(cat, SearchCategory::All | SearchCategory::Auto)
        {
            return true;
        }
        let cat_s = match cat {
            SearchCategory::General => "general",
            SearchCategory::News => "news",
            SearchCategory::Academic => "academic",
            SearchCategory::Tech => "tech",
            SearchCategory::Travel => "travel",
            SearchCategory::Places => "places",
            SearchCategory::Auto | SearchCategory::All => return true,
        };
        self.cfg
            .categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case(cat_s))
    }
}

#[derive(Serialize)]
struct PluginRequest<'a> {
    query: &'a str,
    category: SearchCategory,
    lang: &'a str,
    near: Option<pirgano_core::GeoNear>,
    limit: usize,
}

#[derive(Deserialize)]
struct PluginResponse {
    #[serde(default)]
    hits: Vec<PluginHit>,
}

#[derive(Deserialize)]
struct PluginHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    published_at: Option<DateTime<Utc>>,
    #[serde(default)]
    place: Option<PlaceMetadata>,
}

#[async_trait]
impl SearchProvider for HttpPluginProvider {
    fn name(&self) -> &'static str {
        self.static_name
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let endpoint = self.cfg.url.trim();
        if endpoint.is_empty() || !self.matches_category(q.category) {
            return Ok(Vec::new());
        }
        let timeout_ms = self.cfg.timeout_ms.clamp(200, 5_000);
        let payload = PluginRequest {
            query: &q.query,
            category: q.category,
            lang: &q.lang,
            near: q.near,
            limit: q.limit,
        };

        let fut = async {
            let mut req_builder = self.client.post(endpoint).json(&payload);
            if let Some(key) = self
                .cfg
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                if let Some(hdr) = self
                    .cfg
                    .auth_header
                    .as_deref()
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                {
                    req_builder = req_builder.header(hdr, key);
                } else {
                    req_builder = req_builder.bearer_auth(key);
                }
            }
            let resp = req_builder
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: self.static_name.into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: self.static_name.into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let body: PluginResponse = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: self.static_name.into(),
                message: format!("decode: {e}"),
            })?;
            Ok(body
                .hits
                .into_iter()
                .filter(|h| h.url.starts_with("http://") || h.url.starts_with("https://"))
                .take(q.limit.clamp(1, 15))
                .map(|h| RawHit {
                    url: h.url,
                    title: h.title,
                    snippet: h.snippet,
                    published_at: h.published_at,
                    social: None,
                    place: h.place,
                })
                .collect())
        };

        tokio::time::timeout(Duration::from_millis(timeout_ms), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: self.static_name.into(),
                message: "timeout".into(),
            })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plugin_response_with_place_metadata() {
        let raw: PluginResponse = serde_json::from_str(
            r#"{
                "hits": [{
                    "url": "https://hola.coffee/",
                    "title": "Hola Coffee Roastery",
                    "snippet": "WDC Schema.org LocalBusiness match in Madrid",
                    "place": {
                        "website": "https://hola.coffee/",
                        "opening_hours": "Mo-Fr 08:00-20:00",
                        "distance_km": 0.02
                    }
                }]
            }"#,
        )
        .unwrap();
        assert_eq!(raw.hits.len(), 1);
        assert_eq!(
            raw.hits[0].place.as_ref().unwrap().opening_hours.as_deref(),
            Some("Mo-Fr 08:00-20:00")
        );
    }
}
