use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use krill_core::config::BlueskyConfig;
use krill_core::{KrillError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// Official Bluesky AT Protocol search provider (`com.atproto.server.createSession` +
/// `app.bsky.feed.searchPosts`). 100% legal, 0 EUR with a free Bluesky account + App Password
/// stored in `BLUESKY_HANDLE` / `BLUESKY_APP_PASSWORD` or `~/.config/krill/secrets/bluesky.key`.
pub struct BlueskyProvider {
    client: Client,
    cfg: BlueskyConfig,
    session: Arc<RwLock<Option<CachedSession>>>,
}

#[derive(Clone)]
struct CachedSession {
    access_jwt: String,
    obtained_at: Instant,
}

impl BlueskyProvider {
    pub fn new(client: Client, cfg: BlueskyConfig) -> Self {
        Self {
            client,
            cfg,
            session: Arc::new(RwLock::new(None)),
        }
    }

    async fn get_access_jwt(&self, force_refresh: bool) -> Result<String> {
        if !force_refresh {
            let guard = self.session.read().await;
            if let Some(s) = guard.as_ref() {
                if s.obtained_at.elapsed() < Duration::from_secs(45 * 60) {
                    return Ok(s.access_jwt.clone());
                }
            }
        }

        let handle = self
            .cfg
            .handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| KrillError::Provider {
                provider: "bluesky".into(),
                message: "missing Bluesky handle".into(),
            })?;
        let app_password = self
            .cfg
            .app_password
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| KrillError::Provider {
                provider: "bluesky".into(),
                message: "missing Bluesky app password".into(),
            })?;

        let base = self.cfg.service_url.trim_end_matches('/');
        let url = format!("{base}/xrpc/com.atproto.server.createSession");
        let resp = self
            .client
            .post(&url)
            .json(&serde_json::json!({
                "identifier": handle,
                "password": app_password,
            }))
            .send()
            .await
            .map_err(|e| KrillError::Provider {
                provider: "bluesky".into(),
                message: if e.is_timeout() {
                    "auth timeout".into()
                } else {
                    "auth network error".into()
                },
            })?;

        if !resp.status().is_success() {
            return Err(KrillError::Provider {
                provider: "bluesky".into(),
                message: format!("auth HTTP {}", resp.status()),
            });
        }
        let body: CreateSessionResp = resp.json().await.map_err(|_| KrillError::Provider {
            provider: "bluesky".into(),
            message: "auth decode error".into(),
        })?;

        let jwt = body.access_jwt;
        let mut guard = self.session.write().await;
        *guard = Some(CachedSession {
            access_jwt: jwt.clone(),
            obtained_at: Instant::now(),
        });
        Ok(jwt)
    }

    async fn search_with_jwt(&self, jwt: &str, q: &ProviderQuery) -> std::result::Result<Vec<RawHit>, u16> {
        let base = self.cfg.service_url.trim_end_matches('/');
        let url = format!("{base}/xrpc/app.bsky.feed.searchPosts");
        let links_only = matches!(q.category, krill_core::SearchCategory::Places);
        let limit = if links_only {
            15
        } else {
            q.limit.clamp(5, 15)
        }
        .to_string();
        let sort_mode = if links_only || q.freshness != krill_core::Freshness::Any {
            "latest"
        } else {
            "top"
        };
        let mut params: Vec<(&str, String)> = vec![
            ("q", q.query.clone()),
            ("limit", limit),
            ("sort", sort_mode.to_string()),
        ];
        if q.lang_explicit && q.lang.len() == 2 {
            params.push(("lang", q.lang.clone()));
        }

        let resp = self
            .client
            .get(&url)
            .bearer_auth(jwt)
            .query(&params)
            .send()
            .await
            .map_err(|_| 503u16)?;

        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(status);
        }
        let body: BskySearchResp = resp.json().await.map_err(|_| 500u16)?;
        let promote_external = matches!(
            q.category,
            krill_core::SearchCategory::News
                | krill_core::SearchCategory::Places
                | krill_core::SearchCategory::Travel
                | krill_core::SearchCategory::Tech
                | krill_core::SearchCategory::General
                | krill_core::SearchCategory::Auto
        );
        Ok(map_bsky_posts(body.posts, promote_external, links_only))
    }
}

#[derive(Deserialize)]
struct CreateSessionResp {
    #[serde(rename = "accessJwt")]
    access_jwt: String,
}

#[derive(Deserialize)]
struct BskySearchResp {
    #[serde(default)]
    posts: Vec<BskyPostView>,
}

#[derive(Deserialize)]
struct BskyPostView {
    uri: String,
    author: BskyAuthor,
    record: BskyRecord,
    #[serde(default)]
    embed: Option<serde_json::Value>,
    #[serde(rename = "likeCount", default)]
    like_count: u64,
    #[serde(rename = "repostCount", default)]
    repost_count: u64,
    #[serde(rename = "replyCount", default)]
    reply_count: u64,
}

#[derive(Deserialize)]
struct BskyAuthor {
    handle: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct BskyRecord {
    #[serde(default)]
    text: String,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
    #[serde(default)]
    facets: Vec<serde_json::Value>,
}

#[async_trait]
impl SearchProvider for BlueskyProvider {
    fn name(&self) -> &'static str {
        "bluesky"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if !self.cfg.has_credentials() {
            return Ok(Vec::new());
        }
        let fut = async {
            let jwt = self.get_access_jwt(false).await?;
            match self.search_with_jwt(&jwt, q).await {
                Ok(hits) => Ok(hits),
                Err(401) => {
                    let fresh = self.get_access_jwt(true).await?;
                    self.search_with_jwt(&fresh, q).await.map_err(|code| {
                        KrillError::Provider {
                            provider: "bluesky".into(),
                            message: format!("HTTP {code}"),
                        }
                    })
                }
                Err(429) => Err(KrillError::Provider {
                    provider: "bluesky".into(),
                    message: "rate_limited HTTP 429".into(),
                }),
                Err(code) => Err(KrillError::Provider {
                    provider: "bluesky".into(),
                    message: format!("HTTP {code}"),
                }),
            }
        };

        tokio::time::timeout(Duration::from_millis(2_200), fut)
            .await
            .map_err(|_| KrillError::Provider {
                provider: "bluesky".into(),
                message: "timeout".into(),
            })?
    }
}

fn at_uri_to_web_url(uri: &str, handle: &str) -> Option<String> {
    let rkey = uri.rsplit('/').next().filter(|s| !s.is_empty())?;
    if handle.is_empty() {
        return None;
    }
    Some(format!("https://bsky.app/profile/{handle}/post/{rkey}"))
}

fn is_valid_external_article_url(raw: &str) -> bool {
    let u = raw.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return false;
    }
    let ul = u.to_ascii_lowercase();
    const BLOCKED: &[&str] = &[
        "bsky.app/", "bsky.social/", "tenor.com/", "giphy.com/", "c.org/", "change.org/",
        "gofundme.com/", "ko-fi.com/", "patreon.com/", "youtube.com/", "youtu.be/",
        "tiktok.com/", "instagram.com/", "facebook.com/", "fb.com/", "twitter.com/",
        "x.com/", "t.co/", "amzn.to/", "amazon.com/", "amazon.es/", "open.spotify.com/",
    ];
    !BLOCKED.iter().any(|b| ul.contains(b))
}

struct ExtractedBskyLink {
    url: String,
    title: Option<String>,
    description: Option<String>,
}

/// Extracts the best clean external article/guide URL from a Bluesky post across:
/// 1) `embed.external` / `embed.media.external` (preview card)
/// 2) `record.facets[].features[].uri` (`app.bsky.richtext.facet#link` pasted in post text)
/// 3) `embed.record.embeds[].external` (quoted post external card)
/// Normalizes tracking parameters (`utm_*`, `fbclid`, etc.) via `krill_core::url_norm::normalize_url`.
fn extract_best_external_link(p: &BskyPostView) -> Option<ExtractedBskyLink> {
    // 1. Direct external embed card (or media-wrapped external card)
    let ext_obj = p.embed.as_ref().and_then(|e| {
        e.get("external")
            .or_else(|| e.get("media").and_then(|m| m.get("external")))
            .or_else(|| {
                e.get("record")
                    .and_then(|r| r.get("embeds"))
                    .and_then(|arr| arr.as_array())
                    .and_then(|arr| arr.iter().find_map(|sub| sub.get("external")))
            })
    });
    if let Some(ext) = ext_obj {
        if let Some(raw_uri) = ext.get("uri").and_then(|u| u.as_str()) {
            if is_valid_external_article_url(raw_uri) {
                let clean_url = krill_core::url_norm::normalize_url(raw_uri)
                    .unwrap_or_else(|| raw_uri.trim().to_string());
                let title = ext
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(ToString::to_string);
                let description = ext
                    .get("description")
                    .and_then(|d| d.as_str())
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(ToString::to_string);
                return Some(ExtractedBskyLink {
                    url: clean_url,
                    title,
                    description,
                });
            }
        }
    }

    // 2. Richtext facet links (`record.facets[].features[].uri`) — catches blog/guide/news URLs
    //    pasted in post text without an OpenGraph preview card (very common in Japan/Europe).
    for facet in &p.record.facets {
        let Some(features) = facet.get("features").and_then(|f| f.as_array()) else {
            continue;
        };
        for feat in features {
            if let Some(raw_uri) = feat.get("uri").and_then(|u| u.as_str()) {
                if is_valid_external_article_url(raw_uri) {
                    let clean_url = krill_core::url_norm::normalize_url(raw_uri)
                        .unwrap_or_else(|| raw_uri.trim().to_string());
                    return Some(ExtractedBskyLink {
                        url: clean_url,
                        title: None,
                        description: None,
                    });
                }
            }
        }
    }

    None
}

fn map_bsky_posts(
    posts: Vec<BskyPostView>,
    promote_external: bool,
    links_only: bool,
) -> Vec<RawHit> {
    let mut seen_urls = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in posts {
        let Some(post_url) = at_uri_to_web_url(&p.uri, &p.author.handle) else {
            continue;
        };
        let clean_text: String = p.record.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let ext = extract_best_external_link(&p);

        // In `links_only` mode (Places prose-rescue), drop raw social chatter without a real external URL.
        if links_only && ext.is_none() {
            continue;
        }
        // Allow bridged press posts (e.g. `web.brid.gy`) that have an empty `text` but a valid card title!
        if clean_text.is_empty() && ext.as_ref().and_then(|e| e.title.as_ref()).is_none() {
            continue;
        }

        let author_label = p
            .author
            .display_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|dn| format!("{dn} (@{})", p.author.handle))
            .unwrap_or_else(|| format!("@{}", p.author.handle));

        let fallback_title = if !clean_text.is_empty() {
            format!(
                "{author_label}: {}",
                clean_text.chars().take(90).collect::<String>()
            )
        } else {
            author_label.clone()
        };

        let (url, title) = if promote_external {
            if let Some(ref link) = ext {
                let t = link.title.clone().unwrap_or_else(|| {
                    if !clean_text.is_empty() {
                        clean_text.chars().take(110).collect()
                    } else {
                        fallback_title.clone()
                    }
                });
                (link.url.clone(), t)
            } else {
                (post_url.clone(), fallback_title)
            }
        } else {
            (post_url.clone(), fallback_title)
        };

        if !seen_urls.insert(url.clone()) {
            continue;
        }

        let mut body_parts = Vec::new();
        if let Some(ref desc) = ext.as_ref().and_then(|e| e.description.as_ref()) {
            body_parts.push(desc.chars().take(200).collect::<String>());
        }
        if !clean_text.is_empty() {
            body_parts.push(clean_text.chars().take(260).collect::<String>());
        }
        let mut snippet = format!(
            "{} | likes: {} | reposts: {} | replies: {}",
            body_parts.join(" — "),
            p.like_count,
            p.repost_count,
            p.reply_count
        );
        if promote_external && ext.is_some() {
            snippet.push_str(&format!(" | via Bluesky ({author_label}): {post_url}"));
        } else if let Some(ref link) = ext {
            snippet.push_str(&format!(" | Link: {}", link.url));
        }

        let published_at = p
            .record
            .created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        out.push(RawHit::simple(url, title, snippet, published_at));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_at_uri_and_bsky_posts() {
        assert_eq!(
            at_uri_to_web_url("at://did:plc:abc123/app.bsky.feed.post/3kxyz", "alice.bsky.social")
                .as_deref(),
            Some("https://bsky.app/profile/alice.bsky.social/post/3kxyz")
        );
        let raw: BskySearchResp = serde_json::from_str(
            r#"{
                "posts": [{
                    "uri": "at://did:plc:abc/app.bsky.feed.post/3kxyz",
                    "author": {"handle": "alice.bsky.social", "displayName": "Alice"},
                    "record": {"text": "Great espresso at Hola Coffee in Madrid today!", "createdAt": "2026-06-02T08:00:00Z"},
                    "likeCount": 14,
                    "repostCount": 2,
                    "replyCount": 3
                }]
            }"#,
        )
        .unwrap();
        let hits = map_bsky_posts(raw.posts, false, false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://bsky.app/profile/alice.bsky.social/post/3kxyz");
        assert!(hits[0].snippet.contains("likes: 14"));
    }

    #[test]
    fn extracts_facet_and_bridged_embed_links_and_filters_spam_in_links_only() {
        let raw: BskySearchResp = serde_json::from_str(
            r#"{
                "posts": [
                    {
                        "uri": "at://did:plc:1/app.bsky.feed.post/1",
                        "author": {"handle": "blog.jp"},
                        "record": {
                            "text": "神田神保町のラドリオガイド",
                            "facets": [{"features": [{"$type": "app.bsky.richtext.facet#link", "uri": "https://ama-industry.jp/jimbocho/?utm_source=bluesky"}]}]
                        }
                    },
                    {
                        "uri": "at://did:plc:2/app.bsky.feed.post/2",
                        "author": {"handle": "ilfattoquotidiano.it.web.brid.gy"},
                        "record": {"text": ""},
                        "embed": {"external": {"uri": "https://www.ilfattoquotidiano.it/2025/08/11/quintilio/?utm_medium=social", "title": "Quintilio Alghero article", "description": "Ristorante a Alghero"}}
                    },
                    {
                        "uri": "at://did:plc:3/app.bsky.feed.post/3",
                        "author": {"handle": "spam.bsky.social"},
                        "record": {"text": "Sign petition"},
                        "embed": {"external": {"uri": "https://c.org/abc123", "title": "Petition"}}
                    },
                    {
                        "uri": "at://did:plc:4/app.bsky.feed.post/4",
                        "author": {"handle": "chatter.bsky.social"},
                        "record": {"text": "Just walking past today, nice weather!"}
                    }
                ]
            }"#,
        )
        .unwrap();
        let hits = map_bsky_posts(raw.posts, true, true);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].url, "https://ama-industry.jp/jimbocho");
        assert_eq!(hits[1].url, "https://www.ilfattoquotidiano.it/2025/08/11/quintilio");
        assert_eq!(hits[1].title, "Quintilio Alghero article");
    }
}
