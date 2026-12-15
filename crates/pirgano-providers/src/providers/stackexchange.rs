use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::config::StackExchangeConfig;
use pirgano_core::{PirganoError, Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Stack Exchange API v2.3 (`stackoverflow` for Tech, `travel` for Travel).
/// 100% legal (CC BY-SA), 0 EUR: 300 req/day without key (auto-paces when quota <= 5),
/// or 10,000 req/day with an optional free StackApps key (`STACKEXCHANGE_API_KEY`).
pub struct StackExchangeProvider {
    client: Client,
    cfg: StackExchangeConfig,
    quota_remaining: Arc<AtomicU32>,
}

impl StackExchangeProvider {
    pub fn new(client: Client, cfg: StackExchangeConfig) -> Self {
        Self {
            client,
            cfg,
            quota_remaining: Arc::new(AtomicU32::new(300)),
        }
    }
}

#[derive(Deserialize)]
struct SeResp {
    #[serde(default)]
    items: Vec<SeItem>,
    #[serde(default)]
    quota_remaining: Option<u32>,
}

#[derive(Deserialize)]
struct SeItem {
    #[serde(default)]
    title: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    score: i64,
    #[serde(default)]
    answer_count: u64,
    #[serde(default)]
    is_answered: bool,
    #[serde(default)]
    accepted_answer_id: Option<u64>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    last_activity_date: Option<i64>,
}

#[async_trait]
impl SearchProvider for StackExchangeProvider {
    fn name(&self) -> &'static str {
        "stackexchange"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if self.quota_remaining.load(Ordering::Relaxed) <= 5 {
            return Err(PirganoError::Provider {
                provider: "stackexchange".into(),
                message: "paced: daily Stack Exchange quota nearly exhausted".into(),
            });
        }

        let site = select_stackexchange_site(q.category, &q.query);
        let pagesize = q.limit.clamp(1, 8).to_string();
        let mut params: Vec<(&str, String)> = vec![
            ("order", "desc".into()),
            ("sort", "relevance".into()),
            ("q", q.query.clone()),
            ("site", site.into()),
            ("pagesize", pagesize),
        ];
        if let Some(key) = self
            .cfg
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            params.push(("key", key.to_string()));
        }

        let resp = self
            .client
            .get("https://api.stackexchange.com/2.3/search/advanced")
            .query(&params)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "stackexchange".into(),
                message: if e.is_timeout() {
                    "timeout".into()
                } else {
                    "network error".into()
                },
            })?;

        let status = resp.status();
        if status.as_u16() == 400 || status.as_u16() == 429 || status.as_u16() == 502 {
            return Err(PirganoError::Provider {
                provider: "stackexchange".into(),
                message: format!("rate_limited HTTP {status}"),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "stackexchange".into(),
                message: format!("HTTP {status}"),
            });
        }

        let body: SeResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "stackexchange".into(),
            message: format!("decode: {e}"),
        })?;

        if let Some(rem) = body.quota_remaining {
            self.quota_remaining.store(rem, Ordering::Relaxed);
        }

        Ok(body
            .items
            .into_iter()
            .filter(|i| i.link.starts_with("http"))
            .map(|i| {
                let mut meta = vec![
                    format!("Site: {site}.stackexchange"),
                    format!("Score: {}", i.score),
                    format!(
                        "Answers: {}{}",
                        i.answer_count,
                        if i.accepted_answer_id.is_some() {
                            " (accepted)"
                        } else if i.is_answered {
                            " (answered)"
                        } else {
                            ""
                        }
                    ),
                ];
                if !i.tags.is_empty() {
                    meta.push(format!("Tags: {}", i.tags.join(", ")));
                }
                let published_at = i
                    .last_activity_date
                    .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0));
                RawHit {
                    url: i.link,
                    title: decode_html_entities(&i.title),
                    snippet: meta.join(" | "),
                    published_at,
                    social: None,
                    place: None,
                }
            })
            .collect())
    }
}

fn select_stackexchange_site(category: SearchCategory, query: &str) -> &'static str {
    let ql = query.to_ascii_lowercase();
    if [
        "hiking", "hike", "trail", "sendero", "mountain", "mount ", "pico ", "camping", "trek",
        "summit", "climbing", "backpack",
    ]
    .iter()
    .any(|w| ql.contains(w))
    {
        return "outdoors";
    }
    if [
        "visa",
        "residency",
        "expat",
        "moving to",
        "living in",
        "emigrar",
    ]
    .iter()
    .any(|w| ql.contains(w))
    {
        return "expatriates";
    }
    if [
        "recipe",
        "cooking",
        "roast",
        "espresso extraction",
        "sourdough",
        "ferment",
    ]
    .iter()
    .any(|w| ql.contains(w))
    {
        return "cooking";
    }
    match category {
        SearchCategory::Travel | SearchCategory::Places => "travel",
        SearchCategory::Tech
            if [
                "systemd",
                "ubuntu",
                "debian",
                "arch linux",
                "ssh",
                "nginx",
                "iptables",
                "bash",
                "tmux",
            ]
            .iter()
            .any(|w| ql.contains(w)) =>
        {
            "superuser"
        }
        _ => "stackoverflow",
    }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_basic_html_entities() {
        assert_eq!(
            decode_html_entities("Rust &amp; tokio &#39;timeout&#39; &lt;T&gt;"),
            "Rust & tokio 'timeout' <T>"
        );
    }
}
