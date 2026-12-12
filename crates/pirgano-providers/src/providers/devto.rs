use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official DEV.to (Forem) public articles API (0 EUR, zero API key).
/// Ideal for practical engineering tutorials and community write-ups on `Tech` queries.
pub struct DevToProvider {
    client: Client,
}

impl DevToProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct DevToArticle {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    public_reactions_count: u64,
    #[serde(default)]
    comments_count: u64,
    #[serde(default)]
    tag_list: Vec<String>,
    #[serde(default)]
    published_at: Option<String>,
}

#[async_trait]
impl SearchProvider for DevToProvider {
    fn name(&self) -> &'static str {
        "devto"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let tokens: Vec<String> = q
            .query
            .split(|c: char| !c.is_alphanumeric())
            .map(|t| t.to_ascii_lowercase())
            .filter(|t| t.len() >= 2)
            .collect();
        let Some(primary_tag) = pick_devto_tag(&tokens) else {
            return Ok(Vec::new());
        };

        let fut = async {
            let resp = self
                .client
                .get("https://dev.to/api/articles")
                .query(&[
                    ("tag", primary_tag.as_str()),
                    ("per_page", "25"),
                    ("top", "365"),
                ])
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "devto".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "devto".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }

            let articles: Vec<DevToArticle> =
                resp.json().await.map_err(|e| PirganoError::Provider {
                    provider: "devto".into(),
                    message: format!("decode: {e}"),
                })?;

            let mut scored: Vec<(usize, RawHit)> = Vec::new();
            for a in articles {
                if a.url.is_empty() || a.title.is_empty() {
                    continue;
                }
                let hay = format!(
                    "{} {} {}",
                    a.title.to_ascii_lowercase(),
                    a.description.as_deref().unwrap_or("").to_ascii_lowercase(),
                    a.tag_list.join(" ").to_ascii_lowercase()
                );
                let overlap = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
                if overlap == 0 {
                    continue;
                }
                let mut parts = Vec::new();
                if let Some(d) = a.description.as_deref().filter(|s| !s.trim().is_empty()) {
                    parts.push(d.trim().to_string());
                }
                parts.push(format!(
                    "DEV.to | reactions: {} | comments: {}",
                    a.public_reactions_count, a.comments_count
                ));
                let published_at = a
                    .published_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));

                scored.push((
                    overlap * 100 + (a.public_reactions_count.min(99) as usize),
                    RawHit::simple(a.url, a.title, parts.join(" | "), published_at),
                ));
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            Ok(scored
                .into_iter()
                .take(q.limit.clamp(1, 6))
                .map(|(_, h)| h)
                .collect())
        };

        tokio::time::timeout(Duration::from_millis(1_600), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "devto".into(),
                message: "timeout".into(),
            })?
    }
}

fn pick_devto_tag(tokens: &[String]) -> Option<String> {
    const KNOWN_TAGS: &[&str] = &[
        "rust",
        "python",
        "typescript",
        "javascript",
        "react",
        "nextjs",
        "docker",
        "kubernetes",
        "postgres",
        "postgresql",
        "sql",
        "linux",
        "wasm",
        "webdev",
        "ai",
        "llm",
        "mcp",
        "devops",
        "go",
        "golang",
        "aws",
        "git",
        "css",
        "html",
        "node",
        "nodejs",
        "svelte",
        "vue",
        "security",
    ];
    for t in tokens {
        if KNOWN_TAGS.contains(&t.as_str()) {
            return Some(t.clone());
        }
    }
    tokens.first().cloned()
}
