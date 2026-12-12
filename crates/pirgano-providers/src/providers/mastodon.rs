use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use pirgano_core::config::MastodonConfig;
use pirgano_core::{Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

/// Public Mastodon / Fediverse hashtag timeline provider (no API key required).
/// Promotes embedded external article cards (`card.url`) on `SearchCategory::News`
/// so `web_research` fetches the real news article instead of a Mastodon status shell.
pub struct MastodonProvider {
    client: Client,
    cfg: MastodonConfig,
}

impl MastodonProvider {
    pub fn new(client: Client, cfg: MastodonConfig) -> Self {
        Self { client, cfg }
    }
}

#[derive(Debug, Deserialize)]
struct MastodonStatus {
    url: Option<String>,
    #[serde(default)]
    content: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    favourites_count: u64,
    #[serde(default)]
    reblogs_count: u64,
    #[serde(default)]
    account: Option<MastodonAccount>,
    #[serde(default)]
    card: Option<MastodonCard>,
}

#[derive(Debug, Deserialize)]
struct MastodonAccount {
    #[serde(default)]
    acct: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct MastodonCard {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
}

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "about", "what", "how", "why", "today", "latest", "news", "this",
    "that", "from", "into", "over", "para", "como", "sobre", "noticias", "hoy", "que", "con",
    "los", "las", "del", "una", "uno", "por", "sin",
];

fn extract_tags(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tok in query
        .split(|c: char| !c.is_alphanumeric())
        .map(|s| s.to_ascii_lowercase())
    {
        if tok.len() < 3 || STOPWORDS.contains(&tok.as_str()) {
            continue;
        }
        // Only ASCII alphanumeric hashtags work reliably on public Mastodon tag endpoints
        if !tok.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        if seen.insert(tok.clone()) {
            out.push(tok);
            if out.len() >= 2 {
                break;
            }
        }
    }
    out
}

#[async_trait]
impl SearchProvider for MastodonProvider {
    fn name(&self) -> &'static str {
        "mastodon"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        let tags = extract_tags(&cleaned);
        if tags.is_empty() || self.cfg.instances.is_empty() {
            return Ok(Vec::new());
        }

        let per_call = q.limit.clamp(5, 15);
        let mut urls = Vec::new();
        for inst in self.cfg.instances.iter().take(2) {
            let base = inst.trim_end_matches('/');
            for tag in &tags {
                urls.push(format!(
                    "{base}/api/v1/timelines/tag/{tag}?limit={per_call}"
                ));
            }
        }

        let batches: Vec<Vec<MastodonStatus>> = stream::iter(urls)
            .map(|url| {
                let client = self.client.clone();
                async move {
                    let fut = async {
                        let resp = client.get(&url).send().await.ok()?;
                        if !resp.status().is_success() {
                            return None;
                        }
                        resp.json::<Vec<MastodonStatus>>().await.ok()
                    };
                    tokio::time::timeout(Duration::from_millis(1_300), fut)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

        let promote_external = matches!(q.category, SearchCategory::News);
        let hits = map_statuses(
            batches.into_iter().flatten().collect(),
            promote_external,
            q.limit,
        );
        Ok(hits)
    }
}

fn map_statuses(
    statuses: Vec<MastodonStatus>,
    promote_external: bool,
    limit: usize,
) -> Vec<RawHit> {
    let mut seen_urls = HashSet::new();
    let mut out = Vec::new();

    for st in statuses {
        let post_url = match st.url {
            Some(u) if u.starts_with("http") => u,
            _ => continue,
        };
        let plain = strip_html_tags(&st.content);
        if plain.is_empty() {
            continue;
        }
        let published_at = DateTime::parse_from_rfc3339(&st.created_at)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));

        let author = st
            .account
            .as_ref()
            .map(|a| {
                if !a.display_name.trim().is_empty() {
                    format!("{} (@{})", a.display_name.trim(), a.acct)
                } else {
                    format!("@{}", a.acct)
                }
            })
            .unwrap_or_else(|| "Mastodon".to_string());

        let (final_url, title, snippet) = if let Some(card) = st.card.as_ref().filter(|c| {
            promote_external
                && c.url.starts_with("http")
                && !c.url.contains("mastodon.social")
                && !c.url.contains("tenor.com")
                && !c.url.contains("giphy.com")
        }) {
            let t = if !card.title.trim().is_empty() {
                card.title.trim().to_string()
            } else {
                plain.chars().take(100).collect()
            };
            let desc = if !card.description.trim().is_empty() {
                format!("{} — ", card.description.trim())
            } else {
                String::new()
            };
            let sn = format!(
                "{}{} ({} favs, {} boosts · via Mastodon {})",
                desc,
                plain.chars().take(200).collect::<String>(),
                st.favourites_count,
                st.reblogs_count,
                author
            );
            (card.url.clone(), t, sn)
        } else {
            let short: String = plain.chars().take(90).collect();
            let title = format!("{author}: {short}");
            let sn = format!(
                "{} ({} favs, {} boosts)",
                plain.chars().take(320).collect::<String>(),
                st.favourites_count,
                st.reblogs_count
            );
            (post_url, title, sn)
        };

        if !seen_urls.insert(final_url.clone()) {
            continue;
        }
        out.push(RawHit::simple(final_url, title, snippet, published_at));
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotes_external_card_on_news() {
        let st = MastodonStatus {
            url: Some("https://mastodon.social/@sec/123".into()),
            content: "<p>Important #cryptography advisory from NCSC</p>".into(),
            created_at: "2026-12-03T07:00:00Z".into(),
            favourites_count: 15,
            reblogs_count: 9,
            account: Some(MastodonAccount {
                acct: "sec".into(),
                display_name: "InfoSec".into(),
            }),
            card: Some(MastodonCard {
                url: "https://www.ncsc.gov.uk/news/pqc".into(),
                title: "NCSC PQC Migration Guidance".into(),
                description: "Move to ML-KEM now.".into(),
            }),
        };
        let hits = map_statuses(vec![st], true, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://www.ncsc.gov.uk/news/pqc");
        assert_eq!(hits[0].title, "NCSC PQC Migration Guidance");
    }
}
