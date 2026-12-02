use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use krill_core::{KrillError, Result};
use krill_core::config::MosaicConfig;
use reqwest::Client;
use serde::Deserialize;

pub struct MosaicProvider {
    client: Client,
    cfg: MosaicConfig,
}

impl MosaicProvider {
    pub fn new(client: Client, cfg: MosaicConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Deserialize)]
struct MosaicResp {
    #[serde(default)]
    results: Vec<MosaicItem>,
}

#[derive(Deserialize)]
struct MosaicItem {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default, alias = "textSnippet", alias = "snippet", alias = "full-text")]
    snippet: String,
}

#[async_trait]
impl SearchProvider for MosaicProvider {
    fn name(&self) -> &'static str {
        "mosaic"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/search");
        let mut params = vec![
            ("q", q.query.clone()),
            ("limit", q.limit.clamp(1, 20).to_string()),
        ];
        if let Some(idx) = &self.cfg.search_index {
            params.push(("search_index", idx.clone()));
        }

        let resp = self
            .client
            .get(&url)
            .query(&params)
            .send()
            .await
            .map_err(|e| KrillError::Provider {
                provider: "mosaic".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(KrillError::Provider {
                provider: "mosaic".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: MosaicResp = resp.json().await.map_err(|e| KrillError::Provider {
            provider: "mosaic".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(body
            .results
            .into_iter()
            .filter(|i| i.url.starts_with("http"))
            .map(|i| RawHit {
                url: i.url,
                title: i.title,
                snippet: i.snippet.chars().take(400).collect(),
                published_at: None,
            })
            .collect())
    }
}
