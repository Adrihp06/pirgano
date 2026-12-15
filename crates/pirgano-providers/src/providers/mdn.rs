use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;

/// MDN Web Docs open search API (`developer.mozilla.org/api/v1/search`, zero API keys, ~150 ms).
/// High-precision official reference for Web APIs, JavaScript, TypeScript, HTTP, CSS, HTML, WASM.
pub struct MdnProvider {
    client: Client,
}

impl MdnProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct MdnResp {
    #[serde(default)]
    documents: Vec<MdnDoc>,
}

#[derive(Deserialize)]
struct MdnDoc {
    #[serde(default)]
    title: String,
    #[serde(default)]
    mdn_url: String,
    #[serde(default)]
    summary: String,
}

#[async_trait]
impl SearchProvider for MdnProvider {
    fn name(&self) -> &'static str {
        "mdn"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let size = q.limit.clamp(1, 8).to_string();
        let resp = self
            .client
            .get("https://developer.mozilla.org/api/v1/search")
            .query(&[("q", q.query.as_str()), ("size", size.as_str())])
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "mdn".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "mdn".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: MdnResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "mdn".into(),
            message: format!("decode: {e}"),
        })?;

        Ok(body
            .documents
            .into_iter()
            .filter(|d| !d.mdn_url.is_empty())
            .map(|d| RawHit {
                url: format!("https://developer.mozilla.org{}", d.mdn_url),
                title: d.title,
                snippet: d.summary.chars().take(400).collect(),
                published_at: None,
                social: None,
                place: None,
            })
            .collect())
    }
}
