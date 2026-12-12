use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use pirgano_core::config::OpenAlexConfig;
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official Crossref Works REST API (`https://api.crossref.org/works`) for peer-reviewed
/// papers, DOIs, journals, and publisher abstracts. Keyless (uses optional polite `mailto`).
pub struct CrossrefProvider {
    client: Client,
    mailto: Option<String>,
}

impl CrossrefProvider {
    pub fn new(client: Client, oa_cfg: &OpenAlexConfig) -> Self {
        Self {
            client,
            mailto: oa_cfg.mailto.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct CrossrefResp {
    message: CrossrefMessage,
}

#[derive(Debug, Deserialize)]
struct CrossrefMessage {
    #[serde(default)]
    items: Vec<CrossrefWork>,
}

#[derive(Debug, Deserialize)]
struct CrossrefWork {
    #[serde(default, rename = "DOI")]
    doi: String,
    #[serde(default, rename = "URL")]
    url: String,
    #[serde(default)]
    title: Vec<String>,
    #[serde(default, rename = "abstract")]
    doc_abstract: Option<String>,
    #[serde(default, rename = "container-title")]
    container_title: Vec<String>,
    #[serde(default)]
    author: Vec<CrossrefAuthor>,
    #[serde(default, rename = "is-referenced-by-count")]
    citations: u64,
    #[serde(default)]
    published: Option<CrossrefDateParts>,
}

#[derive(Debug, Deserialize)]
struct CrossrefAuthor {
    #[serde(default)]
    given: String,
    #[serde(default)]
    family: String,
}

#[derive(Debug, Deserialize)]
struct CrossrefDateParts {
    #[serde(default, rename = "date-parts")]
    date_parts: Vec<Vec<i32>>,
}

#[async_trait]
impl SearchProvider for CrossrefProvider {
    fn name(&self) -> &'static str {
        "crossref"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let rows = q.limit.clamp(3, 8).to_string();
        let mut params = vec![
            ("query", cleaned.as_str()),
            ("rows", rows.as_str()),
            (
                "select",
                "DOI,URL,title,abstract,container-title,author,is-referenced-by-count,published",
            ),
        ];
        if let Some(m) = self.mailto.as_deref().filter(|s| !s.trim().is_empty()) {
            params.push(("mailto", m));
        }

        let req = self
            .client
            .get("https://api.crossref.org/works")
            .query(&params);

        let resp = tokio::time::timeout(Duration::from_millis(1_800), req.send())
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "crossref".into(),
                message: "timeout".into(),
            })?
            .map_err(|e| PirganoError::Provider {
                provider: "crossref".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "crossref".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let data: CrossrefResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "crossref".into(),
            message: format!("decode: {e}"),
        })?;

        Ok(map_crossref_works(data.message.items, q.limit))
    }
}

fn map_crossref_works(items: Vec<CrossrefWork>, limit: usize) -> Vec<RawHit> {
    items
        .into_iter()
        .filter_map(|w| {
            let title = w.title.into_iter().next()?.trim().to_string();
            if title.is_empty() {
                return None;
            }
            let url = if w.url.starts_with("http") {
                w.url
            } else if !w.doi.is_empty() {
                format!("https://doi.org/{}", w.doi)
            } else {
                return None;
            };
            let published_at = w
                .published
                .and_then(|p| p.date_parts.into_iter().next())
                .and_then(|parts| {
                    let y = *parts.first()?;
                    let m = parts.get(1).copied().unwrap_or(1).clamp(1, 12) as u32;
                    let d = parts.get(2).copied().unwrap_or(1).clamp(1, 28) as u32;
                    Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).single()
                });
            let authors: Vec<String> = w
                .author
                .into_iter()
                .take(3)
                .map(|a| format!("{} {}", a.given, a.family).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let venue = w.container_title.into_iter().next().unwrap_or_default();
            let abs = w
                .doc_abstract
                .map(|a| strip_jats_tags(&a))
                .unwrap_or_default();

            let mut meta = Vec::new();
            if !authors.is_empty() {
                meta.push(authors.join(", "));
            }
            if !venue.is_empty() {
                meta.push(venue);
            }
            if w.citations > 0 {
                meta.push(format!("{} citations", w.citations));
            }
            let snippet = if abs.is_empty() {
                meta.join(" · ")
            } else {
                format!(
                    "{} — {}",
                    meta.join(" · "),
                    abs.chars().take(260).collect::<String>()
                )
            };
            Some(RawHit::simple(url, title, snippet, published_at))
        })
        .take(limit)
        .collect()
}

fn strip_jats_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_crossref_work_and_strips_jats() {
        let w = CrossrefWork {
            doi: "10.1000/test".into(),
            url: "https://doi.org/10.1000/test".into(),
            title: vec!["Post-Quantum TLS Analysis".into()],
            doc_abstract: Some(
                "<jats:p>A study of <jats:italic>ML-KEM</jats:italic>.</jats:p>".into(),
            ),
            container_title: vec!["IEEE Security".into()],
            author: vec![CrossrefAuthor {
                given: "Bob".into(),
                family: "Key".into(),
            }],
            citations: 42,
            published: Some(CrossrefDateParts {
                date_parts: vec![vec![2026, 6, 15]],
            }),
        };
        let hits = map_crossref_works(vec![w], 5);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("A study of ML-KEM"));
        assert!(hits[0].published_at.is_some());
    }
}
