use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official Open Library Search API (`https://openlibrary.org/search.json`) for books,
/// authors, historical texts, and travel/cultural bibliography. Keyless.
pub struct OpenLibraryProvider {
    client: Client,
}

impl OpenLibraryProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Debug, Deserialize)]
struct OlResp {
    #[serde(default)]
    docs: Vec<OlDoc>,
}

#[derive(Debug, Deserialize)]
struct OlDoc {
    #[serde(default)]
    key: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    author_name: Vec<String>,
    #[serde(default)]
    first_publish_year: Option<i32>,
    #[serde(default)]
    subject: Vec<String>,
}

#[async_trait]
impl SearchProvider for OpenLibraryProvider {
    fn name(&self) -> &'static str {
        "openlibrary"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let limit = q.limit.clamp(3, 8).to_string();
        let req = self
            .client
            .get("https://openlibrary.org/search.json")
            .query(&[
                ("q", cleaned.as_str()),
                ("limit", limit.as_str()),
                ("fields", "key,title,author_name,first_publish_year,subject"),
            ]);

        let resp = tokio::time::timeout(Duration::from_millis(1_800), req.send())
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "openlibrary".into(),
                message: "timeout".into(),
            })?
            .map_err(|e| PirganoError::Provider {
                provider: "openlibrary".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "openlibrary".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let data: OlResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "openlibrary".into(),
            message: format!("decode: {e}"),
        })?;

        Ok(map_ol_docs(data.docs, q.limit))
    }
}

fn map_ol_docs(docs: Vec<OlDoc>, limit: usize) -> Vec<RawHit> {
    docs.into_iter()
        .filter(|d| !d.key.is_empty() && !d.title.is_empty())
        .take(limit)
        .map(|d| {
            let url = format!("https://openlibrary.org{}", d.key);
            let authors = d
                .author_name
                .into_iter()
                .take(3)
                .collect::<Vec<_>>()
                .join(", ");
            let year = d
                .first_publish_year
                .map(|y| format!(" ({y})"))
                .unwrap_or_default();
            let title = if authors.is_empty() {
                format!("{}{}", d.title, year)
            } else {
                format!("{} — {}{}", d.title, authors, year)
            };
            let subjects: Vec<String> = d.subject.into_iter().take(6).collect();
            let snippet = if subjects.is_empty() {
                format!("Book on Open Library: {}", d.title)
            } else {
                format!("Open Library book · Subjects: {}", subjects.join(", "))
            };
            let published_at = d
                .first_publish_year
                .filter(|&y| (1400..=2100).contains(&y))
                .and_then(|y| Utc.with_ymd_and_hms(y, 1, 1, 0, 0, 0).single());
            RawHit::simple(url, title, snippet, published_at)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_openlibrary_docs() {
        let hits = map_ol_docs(
            vec![OlDoc {
                key: "/works/OL123W".into(),
                title: "Applied Cryptography".into(),
                author_name: vec!["Bruce Schneier".into()],
                first_publish_year: Some(1994),
                subject: vec!["Cryptography".into(), "Computer security".into()],
            }],
            5,
        );
        assert_eq!(hits[0].url, "https://openlibrary.org/works/OL123W");
        assert!(hits[0].title.contains("Bruce Schneier"));
        assert!(hits[0].published_at.is_some());
    }
}
