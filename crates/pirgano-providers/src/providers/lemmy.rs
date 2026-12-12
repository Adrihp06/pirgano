use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::config::LemmyConfig;
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official Lemmy v3 API provider (open-source federated Reddit alternative on ActivityPub).
/// 100% legal, 0 EUR, zero API key required.
pub struct LemmyProvider {
    client: Client,
    cfg: LemmyConfig,
}

impl LemmyProvider {
    pub fn new(client: Client, cfg: LemmyConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Deserialize)]
struct LemmySearchResp {
    #[serde(default)]
    posts: Vec<LemmyPostView>,
}

#[derive(Deserialize)]
struct LemmyPostView {
    post: LemmyPost,
    #[serde(default)]
    community: Option<LemmyCommunity>,
    #[serde(default)]
    counts: Option<LemmyCounts>,
}

#[derive(Deserialize)]
struct LemmyPost {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    ap_id: Option<String>,
    #[serde(default)]
    published: Option<String>,
}

#[derive(Deserialize)]
struct LemmyCommunity {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct LemmyCounts {
    #[serde(default)]
    score: i64,
    #[serde(default)]
    comments: i64,
}

#[async_trait]
impl SearchProvider for LemmyProvider {
    fn name(&self) -> &'static str {
        "lemmy"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let url = format!("{base}/api/v3/search");
        let limit = q.limit.clamp(1, 10).to_string();

        let fut = async {
            let resp = self
                .client
                .get(&url)
                .query(&[
                    ("q", q.query.as_str()),
                    ("type_", "Posts"),
                    ("sort", "TopAll"),
                    ("limit", limit.as_str()),
                ])
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "lemmy".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "lemmy".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }

            let body: LemmySearchResp = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: "lemmy".into(),
                message: format!("decode: {e}"),
            })?;
            Ok(map_lemmy_posts(base, body.posts))
        };

        tokio::time::timeout(Duration::from_millis(1_800), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "lemmy".into(),
                message: "timeout".into(),
            })?
    }
}

fn map_lemmy_posts(base: &str, posts: Vec<LemmyPostView>) -> Vec<RawHit> {
    let mut out = Vec::new();
    for pv in posts {
        let title = pv.post.name.trim();
        if title.is_empty() {
            continue;
        }
        let target_url = pv
            .post
            .ap_id
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .unwrap_or_else(|| format!("{base}/post/{}", pv.post.id));

        let mut parts = Vec::new();
        if let Some(c) = pv.community.as_ref().filter(|c| !c.name.is_empty()) {
            parts.push(format!("!{}", c.name));
        }
        if let Some(cnt) = &pv.counts {
            parts.push(format!("score: {} | comments: {}", cnt.score, cnt.comments));
        }
        if let Some(body) = pv.post.body.as_deref() {
            let clean: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
            if !clean.is_empty() {
                let preview: String = clean.chars().take(260).collect();
                parts.push(preview);
            }
        }
        let published_at = pv
            .post
            .published
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        out.push(RawHit::simple(
            target_url,
            title.to_string(),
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
    fn maps_lemmy_posts_cleanly() {
        let raw: LemmySearchResp = serde_json::from_str(
            r#"{
                "posts": [{
                    "post": {
                        "id": 42,
                        "name": "Best coffee roasters in Madrid?",
                        "body": "Looking for specialty coffee spots near Lavapies and Latina.",
                        "ap_id": "https://lemmy.world/post/42",
                        "published": "2026-06-01T10:00:00Z"
                    },
                    "community": {"name": "travel"},
                    "counts": {"score": 18, "comments": 9}
                }]
            }"#,
        )
        .unwrap();
        let hits = map_lemmy_posts("https://lemmy.world", raw.posts);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://lemmy.world/post/42");
        assert!(hits[0].snippet.contains("!travel"));
        assert!(hits[0].snippet.contains("score: 18"));
    }
}
