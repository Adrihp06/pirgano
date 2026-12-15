use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use pirgano_core::config::MarginaliaConfig;
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

pub struct MarginaliaProvider {
    client: Client,
    cfg: MarginaliaConfig,
    limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
}

impl MarginaliaProvider {
    pub fn new(client: Client, cfg: MarginaliaConfig) -> Self {
        // Polite pacing: shared "public" key gets ~1 req / 2.2s to avoid immediate 429 bursts;
        // personal API keys get a higher burst rate.
        let period = if cfg.api_key == "public" {
            Duration::from_millis(2_200)
        } else {
            Duration::from_millis(500)
        };
        let quota = Quota::with_period(period)
            .expect("valid period")
            .allow_burst(NonZeroU32::new(1).unwrap());
        Self {
            client,
            cfg,
            limiter: Arc::new(RateLimiter::direct(quota)),
        }
    }
}

#[derive(Deserialize)]
struct MarginaliaResp {
    #[serde(default)]
    results: Vec<MarginaliaItem>,
}

#[derive(Deserialize)]
struct MarginaliaItem {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
}

#[async_trait]
impl SearchProvider for MarginaliaProvider {
    fn name(&self) -> &'static str {
        "marginalia"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if self.limiter.check().is_err() {
            return Err(PirganoError::Provider {
                provider: "marginalia".into(),
                message: "paced: skipped non-blocking to preserve latency".into(),
            });
        }
        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/search");
        let resp = self
            .client
            .get(&url)
            .header("API-Key", &self.cfg.api_key)
            .query(&[
                ("query", q.query.as_str()),
                ("count", &q.limit.clamp(1, 20).to_string()),
            ])
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "marginalia".into(),
                message: e.to_string(),
            })?;

        let status = resp.status();
        if status.as_u16() == 503 || status.as_u16() == 429 {
            return Err(PirganoError::Provider {
                provider: "marginalia".into(),
                message: format!("rate_limited HTTP {status}"),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "marginalia".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: MarginaliaResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "marginalia".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(body
            .results
            .into_iter()
            .filter(|i| i.url.starts_with("http"))
            .map(|i| RawHit {
                url: i.url,
                title: i.title,
                snippet: i.description,
                published_at: None,
                social: None,
                place: None,
            })
            .collect())
    }
}
