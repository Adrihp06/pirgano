use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use pirgano_core::{Freshness, PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;

pub struct GdeltProvider {
    client: Client,
}

impl GdeltProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct GdeltResp {
    #[serde(default)]
    articles: Vec<GdeltArticle>,
}

#[derive(Deserialize)]
struct GdeltArticle {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    seendate: String,
}

#[async_trait]
impl SearchProvider for GdeltProvider {
    fn name(&self) -> &'static str {
        "gdelt"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        // GDELT Doc API dislikes punctuation/quotes in raw queries; keep clean terms.
        let clean_q: String = q
            .query
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c.is_whitespace() {
                    c
                } else {
                    ' '
                }
            })
            .collect();
        let terms: Vec<&str> = clean_q
            .split_whitespace()
            .filter(|w| w.len() >= 2)
            .take(8)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let gdelt_query = terms.join(" ");

        let timespan = match q.freshness {
            Freshness::Day => "1d",
            Freshness::Week => "1w",
            Freshness::Month => "1m",
            Freshness::Any => "3m",
        };
        let max_records = q.limit.clamp(1, 20).to_string();

        let fut = async {
            let resp = self
                .client
                .get("https://api.gdeltproject.org/api/v2/doc/doc")
                .query(&[
                    ("query", gdelt_query.as_str()),
                    ("mode", "ArtList"),
                    ("format", "json"),
                    ("maxrecords", max_records.as_str()),
                    ("timespan", timespan),
                    ("sort", "HybridRel"),
                ])
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "gdelt".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "gdelt".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }

            let text = resp.text().await.map_err(|e| PirganoError::Provider {
                provider: "gdelt".into(),
                message: e.to_string(),
            })?;
            if !text.trim_start().starts_with('{') {
                // GDELT sometimes returns plain text error message with 200 OK
                return Ok(Vec::new());
            }

            let body: GdeltResp =
                serde_json::from_str(&text).map_err(|e| PirganoError::Provider {
                    provider: "gdelt".into(),
                    message: format!("decode json: {e}"),
                })?;

            Ok(body
                .articles
                .into_iter()
                .filter(|a| a.url.starts_with("http"))
                .map(|a| {
                    let published_at = parse_gdelt_date(&a.seendate);
                    RawHit {
                        url: a.url,
                        title: a.title.clone(),
                        snippet: format!("{} ({})", a.title, a.domain),
                        published_at,
                        social: None,
                        place: None,
                    }
                })
                .collect())
        };

        tokio::time::timeout(std::time::Duration::from_millis(1_800), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "gdelt".into(),
                message: "timeout".into(),
            })?
    }
}

fn parse_gdelt_date(s: &str) -> Option<DateTime<Utc>> {
    // Format: 20261202T101500Z
    NaiveDateTime::parse_from_str(s.trim(), "%Y%m%dT%H%M%SZ")
        .ok()
        .map(|ndt| ndt.and_utc())
}
