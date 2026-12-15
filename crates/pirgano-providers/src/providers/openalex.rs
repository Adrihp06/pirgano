use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::{clean_query, extract_focused_terms};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use pirgano_core::config::OpenAlexConfig;
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;

/// Unified open academic & scientific provider (aggregates arXiv, PubMed, Crossref, journals).
pub struct OpenAlexProvider {
    client: Client,
    cfg: OpenAlexConfig,
}

impl OpenAlexProvider {
    pub fn new(client: Client, cfg: OpenAlexConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Deserialize)]
struct OpenAlexResp {
    #[serde(default)]
    results: Vec<OpenAlexWork>,
}

#[derive(Deserialize)]
struct OpenAlexWork {
    #[serde(default)]
    id: String,
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    publication_date: Option<String>,
    #[serde(default)]
    primary_location: Option<PrimaryLocation>,
    #[serde(default)]
    open_access: Option<OpenAccess>,
    #[serde(default)]
    abstract_inverted_index: Option<HashMap<String, Vec<usize>>>,
}

#[derive(Deserialize)]
struct PrimaryLocation {
    landing_page_url: Option<String>,
}

#[derive(Deserialize)]
struct OpenAccess {
    oa_url: Option<String>,
}

#[async_trait]
impl SearchProvider for OpenAlexProvider {
    fn name(&self) -> &'static str {
        "openalex"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let limit = q.limit.clamp(1, 15);
        let cleaned = clean_query(&q.query);
        let mut hits = self.query_once(&cleaned, limit).await?;
        if hits.len() < 3 {
            let focused = extract_focused_terms(&q.query, 3).join(" ");
            if !focused.is_empty() && focused != cleaned {
                if let Ok(extra) = self.query_once(&focused, limit).await {
                    let mut seen: std::collections::HashSet<String> =
                        hits.iter().map(|h| h.url.clone()).collect();
                    for h in extra {
                        if seen.insert(h.url.clone()) {
                            hits.push(h);
                        }
                    }
                }
            }
        }
        hits.truncate(limit);
        Ok(hits)
    }
}

impl OpenAlexProvider {
    async fn query_once(&self, query: &str, limit: usize) -> Result<Vec<RawHit>> {
        let per_page = limit.to_string();
        let mut params = vec![
            ("search", query),
            ("per-page", per_page.as_str()),
            (
                "select",
                "id,doi,display_name,publication_date,primary_location,open_access,abstract_inverted_index",
            ),
        ];
        let mailto_owned;
        if let Some(m) = &self.cfg.mailto {
            mailto_owned = m.clone();
            params.push(("mailto", mailto_owned.as_str()));
        }

        let resp = self
            .client
            .get("https://api.openalex.org/works")
            .query(&params)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "openalex".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "openalex".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: OpenAlexResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "openalex".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(body
            .results
            .into_iter()
            .filter_map(|w| {
                let url = w
                    .open_access
                    .and_then(|oa| oa.oa_url)
                    .or_else(|| w.primary_location.and_then(|l| l.landing_page_url))
                    .or(w.doi)
                    .unwrap_or(w.id);
                if !url.starts_with("http") {
                    return None;
                }
                let title = w.display_name.unwrap_or_else(|| url.clone());
                let snippet = w
                    .abstract_inverted_index
                    .map(|idx| reconstruct_abstract(&idx, 75))
                    .unwrap_or_default();
                let published_at = w
                    .publication_date
                    .as_deref()
                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .map(|ndt| DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
                Some(RawHit {
                    url,
                    title,
                    snippet,
                    published_at,
                    social: None,
                    place: None,
                })
            })
            .collect())
    }
}

fn reconstruct_abstract(inv: &HashMap<String, Vec<usize>>, max_words: usize) -> String {
    let mut pairs: Vec<(usize, &str)> = Vec::new();
    for (word, positions) in inv {
        for &pos in positions {
            if pos < max_words {
                pairs.push((pos, word.as_str()));
            }
        }
    }
    pairs.sort_unstable_by_key(|(pos, _)| *pos);
    pairs
        .into_iter()
        .map(|(_, w)| w)
        .collect::<Vec<_>>()
        .join(" ")
}
