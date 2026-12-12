use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use pirgano_core::{PirganoError, Result};
use pirgano_fetch::CacheStore;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// High-signal technical & security community aggregator via official public JSON feeds
/// (`https://lobste.rs/hottest.json`, `/newest.json`, and `/t/<tag>.json`).
pub struct LobstersProvider {
    client: Client,
    cache: CacheStore,
}

impl LobstersProvider {
    pub fn new(client: Client, cache: CacheStore) -> Self {
        Self { client, cache }
    }

    async fn load_feed(&self, url: &str) -> Vec<LobsterStory> {
        let key = format!("lobsters:{url}");
        if let Some(cached) = self.cache.get_kv(&key).await {
            if let Ok(items) = serde_json::from_str::<Vec<LobsterStory>>(&cached) {
                return items;
            }
        }

        let fut = async {
            let resp = self.client.get(url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.json::<Vec<LobsterStory>>().await.ok()
        };
        let Some(items) = tokio::time::timeout(Duration::from_millis(1_200), fut)
            .await
            .ok()
            .flatten()
        else {
            return Vec::new();
        };

        if let Ok(json) = serde_json::to_string(&items) {
            self.cache.put_kv(&key, &json, 300).await;
        }
        items
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LobsterStory {
    short_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    comments_url: String,
    #[serde(default)]
    description_plain: String,
    #[serde(default)]
    score: i64,
    #[serde(default)]
    comment_count: i64,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    tags: Vec<String>,
}

const KNOWN_TAGS: &[(&str, &str)] = &[
    ("security", "security"),
    ("seguridad", "security"),
    ("crypto", "crypto"),
    ("cryptography", "crypto"),
    ("criptografia", "crypto"),
    ("quantum", "security"),
    ("rust", "rust"),
    ("linux", "linux"),
    ("kernel", "linux"),
    ("python", "python"),
    ("javascript", "javascript"),
    ("typescript", "javascript"),
    ("web", "web"),
    ("browser", "browsers"),
    ("database", "databases"),
    ("postgres", "databases"),
    ("sql", "databases"),
    ("network", "networking"),
    ("privacy", "privacy"),
    ("compiler", "compilers"),
    ("distributed", "distributed"),
    ("ai", "ai"),
    ("llm", "ai"),
    ("wasm", "wasm"),
    ("c++", "c++"),
    ("go", "go"),
    ("golang", "go"),
];

#[async_trait]
impl SearchProvider for LobstersProvider {
    fn name(&self) -> &'static str {
        "lobsters"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        let folded = fold_basic(&cleaned);
        let terms: Vec<String> = folded
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 2)
            .map(String::from)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut urls = vec![
            "https://lobste.rs/hottest.json".to_string(),
            "https://lobste.rs/newest.json".to_string(),
        ];
        let mut added_tags = HashSet::new();
        for &(kw, tag) in KNOWN_TAGS {
            if folded.contains(kw) && added_tags.insert(tag) && urls.len() < 4 {
                urls.push(format!("https://lobste.rs/t/{tag}.json"));
            }
        }

        let all: Vec<LobsterStory> = stream::iter(urls)
            .map(|u| async move { self.load_feed(&u).await })
            .buffer_unordered(4)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .flatten()
            .collect();

        if all.is_empty() {
            return Err(PirganoError::Provider {
                provider: "lobsters".into(),
                message: "empty or timed-out lobsters feed".into(),
            });
        }

        let mut dedup: HashMap<String, LobsterStory> = HashMap::new();
        for story in all {
            dedup.entry(story.short_id.clone()).or_insert(story);
        }

        let hits = score_and_map(dedup.into_values().collect(), &terms, q.limit);
        Ok(hits)
    }
}

fn score_and_map(stories: Vec<LobsterStory>, terms: &[String], limit: usize) -> Vec<RawHit> {
    let min_matches = if terms.len() >= 3 { 2 } else { 1 };
    let mut scored: Vec<(i64, LobsterStory)> = stories
        .into_iter()
        .filter_map(|s| {
            let hay_title = fold_basic(&s.title);
            let hay_tags = fold_basic(&s.tags.join(" "));
            let hay_desc = fold_basic(&s.description_plain);

            let mut matched = 0usize;
            let mut weight = 0i64;
            for t in terms {
                if hay_title.contains(t.as_str()) {
                    matched += 1;
                    weight += 30;
                } else if hay_tags.contains(t.as_str()) {
                    matched += 1;
                    weight += 20;
                } else if hay_desc.contains(t.as_str()) {
                    matched += 1;
                    weight += 10;
                }
            }
            if matched >= min_matches {
                let pop = (s.score.max(0).min(100)) / 5;
                Some((weight + (matched as i64) * 15 + pop, s))
            } else {
                None
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.created_at.cmp(&a.1.created_at))
    });

    scored
        .into_iter()
        .take(limit)
        .filter_map(|(_, s)| {
            let url = if s.url.starts_with("http") {
                s.url
            } else if s.comments_url.starts_with("http") {
                s.comments_url.clone()
            } else {
                return None;
            };
            let published_at = DateTime::parse_from_rfc3339(&s.created_at)
                .ok()
                .map(|dt| dt.with_timezone(&Utc));
            let tags_str = if s.tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", s.tags.join(", "))
            };
            let desc = s.description_plain.trim();
            let snippet = if desc.is_empty() {
                format!(
                    "Lobsters{} ({} points, {} comments) — {}",
                    tags_str, s.score, s.comment_count, s.comments_url
                )
            } else {
                format!(
                    "{} — Lobsters{} ({} points, {} comments)",
                    desc.chars().take(240).collect::<String>(),
                    tags_str,
                    s.score,
                    s.comment_count
                )
            };
            Some(RawHit::simple(url, s.title, snippet, published_at))
        })
        .collect()
}

fn fold_basic(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_and_maps_lobsters_stories() {
        let stories = vec![
            LobsterStory {
                short_id: "abc".into(),
                title: "Post Quantum WireGuard v2".into(),
                url: "https://example.org/pq-wg".into(),
                comments_url: "https://lobste.rs/s/abc".into(),
                description_plain: String::new(),
                score: 45,
                comment_count: 12,
                created_at: "2026-12-02T16:25:01Z".into(),
                tags: vec!["security".into(), "networking".into()],
            },
            LobsterStory {
                short_id: "def".into(),
                title: "Baking sourdough bread".into(),
                url: "https://example.org/bread".into(),
                comments_url: "https://lobste.rs/s/def".into(),
                description_plain: String::new(),
                score: 90,
                comment_count: 30,
                created_at: "2026-12-02T16:25:01Z".into(),
                tags: vec!["culture".into()],
            },
        ];
        let hits = score_and_map(stories, &["quantum".into(), "wireguard".into()], 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://example.org/pq-wg");
        assert!(hits[0].snippet.contains("security"));
    }
}
