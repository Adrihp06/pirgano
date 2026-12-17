use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::extract_focused_terms;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{Freshness, PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;

pub struct HackerNewsProvider {
    client: Client,
    variants: bool,
}

impl HackerNewsProvider {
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
struct HnResp {
    #[serde(default)]
    hits: Vec<HnHit>,
}

#[derive(Deserialize)]
struct HnHit {
    /// Algolia names it `objectID`; without the rename every self post linked to `item?id=`.
    #[serde(default, rename = "objectID")]
    object_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    story_text: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    points: Option<i64>,
    #[serde(default)]
    num_comments: Option<i64>,
}

#[async_trait]
impl SearchProvider for HackerNewsProvider {
    fn name(&self) -> &'static str {
        "hackernews"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        // Use `/api/v1/search` with `numericFilters=created_at_i>...` for freshness:
        // ~2x faster than `/search_by_date` and ranked by relevance + points within the time window.
        let endpoint = "https://hn.algolia.com/api/v1/search";
        let limit = q.limit.clamp(1, 20);
        let focused3 = extract_focused_terms(&q.query, 3).join(" ");
        let focused2 = extract_focused_terms(&q.query, 2).join(" ");
        let first_q = if focused3.is_empty() {
            q.query.clone()
        } else {
            focused3
        };

        let t0 = std::time::Instant::now();
        let mut hits = tokio::time::timeout(
            std::time::Duration::from_millis(1_900),
            self.query_once(endpoint, &first_q, q.freshness, limit),
        )
        .await
        .map_err(|_| PirganoError::Provider {
            provider: "hackernews".into(),
            message: "timeout".into(),
        })??;

        if self.variants
            && hits.len() < 2
            && t0.elapsed() < std::time::Duration::from_millis(900)
            && !focused2.is_empty()
            && focused2 != first_q
        {
            if let Ok(Ok(extra)) = tokio::time::timeout(
                std::time::Duration::from_millis(900),
                self.query_once(endpoint, &focused2, q.freshness, limit),
            )
            .await
            {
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

impl HackerNewsProvider {
    async fn query_once(
        &self,
        endpoint: &str,
        query: &str,
        freshness: Freshness,
        limit: usize,
    ) -> Result<Vec<RawHit>> {
        let mut params = vec![
            ("query", query.to_string()),
            ("tags", "story".to_string()),
            ("hitsPerPage", limit.to_string()),
        ];

        if freshness != Freshness::Any {
            let secs = match freshness {
                Freshness::Day => 86_400,
                Freshness::Week => 7 * 86_400,
                Freshness::Month => 30 * 86_400,
                Freshness::Any => 0,
            };
            let since = Utc::now().timestamp() - secs;
            params.push(("numericFilters", format!("created_at_i>{since}")));
        }

        let resp = self
            .client
            .get(endpoint)
            .query(&params)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "hackernews".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "hackernews".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: HnResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "hackernews".into(),
            message: format!("decode json: {e}"),
        })?;

        Ok(body
            .hits
            .into_iter()
            .filter_map(|h| {
                let title = h.title?;
                // Algolia sometimes returns a hit with no objectID; its item link would be
                // `item?id=` and lead nowhere.
                if h.object_id.trim().is_empty()
                    && !h.url.as_deref().is_some_and(|u| u.starts_with("http"))
                {
                    return None;
                }
                let url = h.url.filter(|u| u.starts_with("http")).unwrap_or_else(|| {
                    format!("https://news.ycombinator.com/item?id={}", h.object_id)
                });
                let snippet = h.story_text.unwrap_or_else(|| {
                    format!(
                        "HN story ({} pts, {} comments): {}",
                        h.points.unwrap_or(0),
                        h.num_comments.unwrap_or(0),
                        title
                    )
                });
                let published_at = h
                    .created_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                Some(RawHit {
                    url,
                    title,
                    snippet: snippet.chars().take(400).collect(),
                    published_at,
                    social: None,
                    place: None,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn algolia_object_id_is_read() {
        let body: HnResp = serde_json::from_str(
            r#"{"hits":[{"objectID":"42","title":"Ask HN: x","url":null,"points":3}]}"#,
        )
        .unwrap();
        assert_eq!(body.hits[0].object_id, "42");
    }
}
