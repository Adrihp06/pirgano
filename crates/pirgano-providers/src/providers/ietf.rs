use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official IETF Datatracker API (`datatracker.ietf.org/api/v1/doc/document/`)
/// for RFCs and Internet-Drafts (cryptography, TLS, HTTP, DNS, OAuth, PQC, networking).
pub struct IetfProvider {
    client: Client,
}

impl IetfProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Debug, Deserialize)]
struct IetfResp {
    #[serde(default)]
    objects: Vec<IetfDoc>,
}

#[derive(Debug, Deserialize)]
struct IetfDoc {
    #[serde(default)]
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default, rename = "abstract")]
    doc_abstract: String,
    #[serde(default)]
    time: String,
    #[serde(default)]
    rfc: Option<String>,
}

fn pick_ietf_keyword(query: &str) -> Option<(bool, String)> {
    let lc = query.to_ascii_lowercase();
    // Explicit RFC number (e.g. "RFC 9180" or "rfc9180")
    let tokens: Vec<&str> = lc
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for (i, &t) in tokens.iter().enumerate() {
        if t.starts_with("rfc") && t.len() >= 6 && t[3..].chars().all(|c| c.is_ascii_digit()) {
            return Some((true, t.to_string()));
        }
        if t == "rfc" {
            if let Some(&num) = tokens.get(i + 1) {
                if num.len() >= 3 && num.chars().all(|c| c.is_ascii_digit()) {
                    return Some((true, format!("rfc{num}")));
                }
            }
        }
    }

    // Otherwise pick the most distinctive ASCII technical term
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "what", "how", "standard", "protocol", "ietf", "draft",
        "security", "today", "latest", "news", "rust", "python",
    ];
    tokens
        .into_iter()
        .filter(|t| {
            t.len() >= 3 && t.chars().all(|c| c.is_ascii_alphanumeric()) && !STOP.contains(t)
        })
        .max_by_key(|t| t.len())
        .map(|s| (false, s.to_string()))
}

#[async_trait]
impl SearchProvider for IetfProvider {
    fn name(&self) -> &'static str {
        "ietf"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        let Some((is_rfc_name, term)) = pick_ietf_keyword(&cleaned) else {
            return Ok(Vec::new());
        };

        let limit = q.limit.clamp(5, 10).to_string();
        let filter_key = if is_rfc_name {
            "name__icontains"
        } else {
            "title__icontains"
        };

        let req = self
            .client
            .get("https://datatracker.ietf.org/api/v1/doc/document/")
            .query(&[
                ("format", "json"),
                ("limit", limit.as_str()),
                (filter_key, term.as_str()),
            ]);

        let resp = tokio::time::timeout(Duration::from_millis(1_600), req.send())
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "ietf".into(),
                message: "timeout".into(),
            })?
            .map_err(|e| PirganoError::Provider {
                provider: "ietf".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "ietf".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let data: IetfResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "ietf".into(),
            message: format!("decode: {e}"),
        })?;

        Ok(map_ietf_docs(data.objects, q.limit))
    }
}

fn map_ietf_docs(docs: Vec<IetfDoc>, limit: usize) -> Vec<RawHit> {
    docs.into_iter()
        .filter(|d| !d.name.is_empty() && !d.title.is_empty())
        .take(limit)
        .map(|d| {
            let url = format!("https://datatracker.ietf.org/doc/{}/", d.name);
            let label = d
                .rfc
                .as_deref()
                .map(|r| format!("RFC {r}"))
                .unwrap_or_else(|| d.name.clone());
            let title = format!("{label}: {}", d.title.trim());
            let published_at = DateTime::parse_from_rfc3339(&d.time)
                .ok()
                .map(|dt| dt.with_timezone(&Utc));
            let abs = d
                .doc_abstract
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let snippet = if abs.is_empty() {
                format!("IETF document {}", d.name)
            } else {
                abs.chars().take(360).collect()
            };
            RawHit::simple(url, title, snippet, published_at)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rfc_and_maps_docs() {
        assert_eq!(
            pick_ietf_keyword("RFC 9180 HPKE"),
            Some((true, "rfc9180".into()))
        );
        assert_eq!(
            pick_ietf_keyword("post-quantum cryptography"),
            Some((false, "cryptography".into()))
        );
        let hits = map_ietf_docs(
            vec![IetfDoc {
                name: "rfc9180".into(),
                title: "Hybrid Public Key Encryption".into(),
                doc_abstract: "This document describes hybrid public key encryption (HPKE).".into(),
                time: "2022-02-15T12:00:00Z".into(),
                rfc: Some("9180".into()),
            }],
            5,
        );
        assert_eq!(hits[0].url, "https://datatracker.ietf.org/doc/rfc9180/");
        assert!(hits[0].title.starts_with("RFC 9180:"));
    }
}
