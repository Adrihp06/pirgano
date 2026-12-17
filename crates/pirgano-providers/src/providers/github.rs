use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::extract_focused_terms;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;

/// Official GitHub Public Repository Search API (keyless, fast, great for latest AI/agent/dev tooling).
pub struct GitHubProvider {
    client: Client,
    variants: bool,
}

impl GitHubProvider {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            variants: false,
        }
    }

    pub(crate) fn with_variants(mut self, enabled: bool) -> Self {
        self.variants = enabled;
        self
    }
}

#[derive(Deserialize)]
struct GhResp {
    #[serde(default)]
    items: Vec<GhRepo>,
}

#[derive(Deserialize)]
struct GhRepo {
    full_name: String,
    html_url: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    stargazers_count: u64,
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    language: Option<String>,
}

#[async_trait]
impl SearchProvider for GitHubProvider {
    fn name(&self) -> &'static str {
        "github"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let limit = q.limit.clamp(1, 10);
        // Repository search ANDs all terms against project metadata. A
        // configuration question is about the project itself. Look it up by
        // name once and discard packages and examples with similar names.
        if let Some(setting) = crate::query_focus::project_setting(&q.query) {
            let mut hits = self.query_once(setting.project, 10).await?;
            hits.retain(|h| {
                h.title
                    .split_once('/')
                    .is_some_and(|(_, name)| name.eq_ignore_ascii_case(setting.project))
            });
            hits.truncate(limit);
            return Ok(hits);
        }
        // GitHub Search applies strict AND across all words: try top 3 focused terms first,
        // and optionally relax to top 2 highest-specificity tokens (e.g. "rmcp", "ModernBERT Model2Vec")
        // if too few results match.
        let focused3 = extract_focused_terms(&q.query, 3).join(" ");
        let focused2 = extract_focused_terms(&q.query, 2).join(" ");
        let first_q = if focused3.is_empty() {
            q.query.clone()
        } else {
            focused3
        };

        let mut hits = self.query_once(&first_q, limit).await?;
        if self.variants && hits.len() < 2 && !focused2.is_empty() && focused2 != first_q {
            if let Ok(extra) = self.query_once(&focused2, limit).await {
                let mut seen: std::collections::HashSet<String> =
                    hits.iter().map(|h| h.url.clone()).collect();
                for h in extra {
                    if seen.insert(h.url.clone()) {
                        hits.push(h);
                    }
                }
            }
        }
        hits.truncate(limit);
        Ok(hits)
    }
}

impl GitHubProvider {
    async fn query_once(&self, query: &str, limit: usize) -> Result<Vec<RawHit>> {
        let per_page = limit.to_string();
        let resp = self
            .client
            .get("https://api.github.com/search/repositories")
            .header("Accept", "application/vnd.github+json")
            .query(&[
                ("q", query),
                ("sort", "stars"),
                ("order", "desc"),
                ("per_page", per_page.as_str()),
            ])
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "github".into(),
                message: e.to_string(),
            })?;

        let status = resp.status();
        if status.as_u16() == 403 || status.as_u16() == 429 {
            return Err(PirganoError::Provider {
                provider: "github".into(),
                message: format!("rate_limited HTTP {status}"),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "github".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: GhResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "github".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(body
            .items
            .into_iter()
            .map(|r| {
                let published_at = r
                    .pushed_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                let lang_tag = r
                    .language
                    .as_deref()
                    .map(|l| format!(" [{l}]"))
                    .unwrap_or_default();
                let snippet = format!(
                    "{} ({}★{})",
                    r.description.unwrap_or_default(),
                    r.stargazers_count,
                    lang_tag
                );
                RawHit {
                    url: r.html_url,
                    title: r.full_name,
                    snippet,
                    published_at,
                    social: None,
                    place: None,
                }
            })
            .collect())
    }
}
