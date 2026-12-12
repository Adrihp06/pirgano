use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::config::DiscourseConfig;
use pirgano_core::{Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Generic Discourse `/search.json` provider (100% official public API, 0 EUR, zero API keys).
/// Searches category-appropriate public Discourse forums (`community.openstreetmap.org`,
/// `users.rust-lang.org`, `discuss.python.org`) plus any user-configured `extra_hosts`.
pub struct DiscourseProvider {
    client: Client,
    cfg: DiscourseConfig,
}

impl DiscourseProvider {
    pub fn new(client: Client, cfg: DiscourseConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Deserialize)]
struct DiscourseResp {
    #[serde(default)]
    posts: Vec<DiscoursePost>,
    #[serde(default)]
    topics: Vec<DiscourseTopic>,
}

#[derive(Deserialize)]
struct DiscoursePost {
    #[serde(default)]
    topic_id: u64,
    #[serde(default)]
    post_number: u64,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    blurb: String,
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct DiscourseTopic {
    id: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    posts_count: u64,
}

#[async_trait]
impl SearchProvider for DiscourseProvider {
    fn name(&self) -> &'static str {
        "discourse"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let hosts = select_discourse_hosts(q, &self.cfg.extra_hosts);
        if hosts.is_empty() {
            return Ok(Vec::new());
        }

        let per_host = q.limit.clamp(1, 5);
        let futs = hosts.into_iter().map(|host| {
            let query = q.query.clone();
            async move {
                tokio::time::timeout(
                    Duration::from_millis(1_400),
                    self.query_host(&host, &query, per_host),
                )
                .await
                .unwrap_or_default()
            }
        });

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for batch in futures::future::join_all(futs).await {
            for h in batch {
                if seen.insert(h.url.clone()) {
                    out.push(h);
                }
            }
        }
        out.truncate(q.limit.clamp(1, 8));
        Ok(out)
    }
}

impl DiscourseProvider {
    async fn query_host(&self, host: &str, query: &str, limit: usize) -> Vec<RawHit> {
        let clean_host = host
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        if clean_host.is_empty() {
            return Vec::new();
        }
        let url = format!("https://{clean_host}/search.json");
        let Ok(resp) = self
            .client
            .get(&url)
            .header("Accept", "application/json")
            .query(&[("q", query)])
            .send()
            .await
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(body) = resp.json::<DiscourseResp>().await else {
            return Vec::new();
        };
        map_discourse_resp(clean_host, body, limit)
    }
}

fn select_discourse_hosts(q: &ProviderQuery, extra_hosts: &[String]) -> Vec<String> {
    let mut hosts: Vec<String> = extra_hosts
        .iter()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect();

    let ql = q.query.to_ascii_lowercase();
    match q.category {
        SearchCategory::Tech => {
            if ql.contains("nixos") || ql.contains("nix ") || ql.contains("flake") {
                hosts.push("discourse.nixos.org".into());
            } else if ql.contains("home assistant")
                || ql.contains("zigbee")
                || ql.contains("esphome")
            {
                hosts.push("community.home-assistant.io".into());
            } else if ql.contains("huggingface")
                || ql.contains("transformers")
                || ql.contains("diffusers")
                || ql.contains("llm")
            {
                hosts.push("discuss.huggingface.co".into());
            } else if ql.contains("golang") || ql.contains(" go ") {
                hosts.push("forum.golangbridge.org".into());
            } else if ql.contains("python")
                || ql.contains("django")
                || ql.contains("fastapi")
                || ql.contains("pytest")
            {
                hosts.push("discuss.python.org".into());
            } else {
                hosts.push("users.rust-lang.org".into());
                if !ql.contains("rust") && !ql.contains("cargo") && !ql.contains("tokio") {
                    hosts.push("discuss.python.org".into());
                }
            }
        }
        SearchCategory::Travel | SearchCategory::Places => {
            hosts.push("community.openstreetmap.org".into());
        }
        _ => {
            if ql.contains("rust") || ql.contains("cargo") {
                hosts.push("users.rust-lang.org".into());
            } else if ql.contains("python") {
                hosts.push("discuss.python.org".into());
            } else {
                hosts.push("community.openstreetmap.org".into());
            }
        }
    }

    let mut dedup = Vec::new();
    for h in hosts {
        if !dedup.iter().any(|x: &String| x.eq_ignore_ascii_case(&h)) {
            dedup.push(h);
        }
    }
    dedup.truncate(3);
    dedup
}

fn map_discourse_resp(host: &str, resp: DiscourseResp, limit: usize) -> Vec<RawHit> {
    let topics: HashMap<u64, &DiscourseTopic> = resp.topics.iter().map(|t| (t.id, t)).collect();
    let mut seen_topics = HashSet::new();
    let mut out = Vec::new();

    for post in resp.posts {
        if !seen_topics.insert(post.topic_id) {
            continue;
        }
        let Some(topic) = topics.get(&post.topic_id) else {
            continue;
        };
        if topic.title.trim().is_empty() {
            continue;
        }
        let slug = if topic.slug.is_empty() {
            "topic"
        } else {
            topic.slug.as_str()
        };
        let url = if post.post_number > 1 {
            format!("https://{host}/t/{slug}/{}/{}", topic.id, post.post_number)
        } else {
            format!("https://{host}/t/{slug}/{}", topic.id)
        };
        let mut parts = vec![format!("Forum: {host} ({} posts)", topic.posts_count)];
        if let Some(user) = post.username.as_deref().filter(|u| !u.is_empty()) {
            parts.push(format!("@{user}"));
        }
        let blurb: String = post.blurb.split_whitespace().collect::<Vec<_>>().join(" ");
        if !blurb.is_empty() {
            parts.push(blurb);
        }
        let published_at = post
            .created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        out.push(RawHit::simple(
            url,
            topic.title.trim().to_string(),
            parts.join(" | "),
            published_at,
        ));
        if out.len() >= limit {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_discourse_topics_and_posts() {
        let raw: DiscourseResp = serde_json::from_str(
            r#"{
                "posts": [{
                    "topic_id": 100,
                    "post_number": 3,
                    "username": "alice",
                    "blurb": "Use opening_hours tag with semicolons.",
                    "created_at": "2026-04-02T09:00:00Z"
                }],
                "topics": [{
                    "id": 100,
                    "title": "Tagging opening_hours in Japan",
                    "slug": "tagging-opening-hours-in-japan",
                    "posts_count": 12
                }]
            }"#,
        )
        .unwrap();
        let hits = map_discourse_resp("community.openstreetmap.org", raw, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].url,
            "https://community.openstreetmap.org/t/tagging-opening-hours-in-japan/100/3"
        );
        assert!(hits[0].snippet.contains("@alice"));
    }
}
