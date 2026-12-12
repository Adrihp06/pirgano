use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Official Internet Archive search API (`archive.org/advancedsearch.php`, 0 EUR, zero API key).
/// Searches 100M+ books, local histories, travel guides, periodicals, and cultural archives.
pub struct ArchiveOrgProvider {
    client: Client,
}

impl ArchiveOrgProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct ArchiveResp {
    response: Option<ArchiveBody>,
}

#[derive(Deserialize)]
struct ArchiveBody {
    #[serde(default)]
    docs: Vec<ArchiveDoc>,
}

#[derive(Deserialize)]
struct ArchiveDoc {
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    title: Option<Value>,
    #[serde(default)]
    description: Option<Value>,
    #[serde(default)]
    mediatype: Option<String>,
    #[serde(default)]
    date: Option<String>,
}

#[async_trait]
impl SearchProvider for ArchiveOrgProvider {
    fn name(&self) -> &'static str {
        "archive_org"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let rows = q.limit.clamp(1, 6).to_string();
        let fut = async {
            let resp = self
                .client
                .get("https://archive.org/advancedsearch.php")
                .query(&[
                    ("q", q.query.as_str()),
                    ("output", "json"),
                    ("rows", rows.as_str()),
                    ("fl[]", "identifier"),
                    ("fl[]", "title"),
                    ("fl[]", "description"),
                    ("fl[]", "mediatype"),
                    ("fl[]", "date"),
                ])
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "archive_org".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "archive_org".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let body: ArchiveResp = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: "archive_org".into(),
                message: format!("decode: {e}"),
            })?;
            Ok(map_archive_docs(
                body.response.map(|r| r.docs).unwrap_or_default(),
            ))
        };

        tokio::time::timeout(Duration::from_millis(1_800), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "archive_org".into(),
                message: "timeout".into(),
            })?
    }
}

fn value_as_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn map_archive_docs(docs: Vec<ArchiveDoc>) -> Vec<RawHit> {
    let mut out = Vec::new();
    for d in docs {
        let id = d.identifier.trim();
        if id.is_empty() {
            continue;
        }
        let title = value_as_text(d.title.as_ref());
        let title = if title.is_empty() {
            id.to_string()
        } else {
            title
        };
        let mut parts = Vec::new();
        if let Some(mt) = d.mediatype.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("Internet Archive ({mt})"));
        }
        let desc = value_as_text(d.description.as_ref());
        if !desc.is_empty() {
            let clean: String = desc.split_whitespace().collect::<Vec<_>>().join(" ");
            parts.push(clean.chars().take(280).collect());
        }
        let published_at = d
            .date
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        out.push(RawHit::simple(
            format!("https://archive.org/details/{id}"),
            title,
            parts.join(" | "),
            published_at,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_archive_org_docs() {
        let raw: ArchiveResp = serde_json::from_str(
            r#"{
                "response": {
                    "docs": [{
                        "identifier": "edinburgh-grassmarket-1890",
                        "title": "Memorials of Edinburgh in the Olden Time",
                        "description": ["Historical account of the Grassmarket and Covenanters Memorial."],
                        "mediatype": "texts"
                    }]
                }
            }"#,
        )
        .unwrap();
        let hits = map_archive_docs(raw.response.unwrap().docs);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].url,
            "https://archive.org/details/edinburgh-grassmarket-1890"
        );
        assert!(hits[0].snippet.contains("Grassmarket"));
    }
}
