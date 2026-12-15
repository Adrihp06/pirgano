use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use pirgano_core::config::BlueskyConfig;
use pirgano_core::url_norm::parse_map_redirect_url;
use pirgano_core::{PirganoError, PlaceMetadata, Result};
use reqwest::Client;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// Official Bluesky AT Protocol search provider (`com.atproto.server.createSession` +
/// `app.bsky.feed.searchPosts`). 100% legal, 0 EUR with a free Bluesky account + App Password
/// stored in `BLUESKY_HANDLE` / `BLUESKY_APP_PASSWORD` or `~/.config/pirgano/secrets/bluesky.key`.
pub struct BlueskyProvider {
    client: Client,
    no_redirect_client: Client,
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
        let no_redirect_client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(1_500))
            .build()
            .unwrap_or_else(|_| client.clone());
        Self {
            client,
            no_redirect_client,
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
            .ok_or_else(|| PirganoError::Provider {
                provider: "bluesky".into(),
                message: "missing Bluesky handle".into(),
            })?;
        let app_password = self
            .cfg
            .app_password
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PirganoError::Provider {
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
            .map_err(|e| PirganoError::Provider {
                provider: "bluesky".into(),
                message: if e.is_timeout() {
                    "auth timeout".into()
                } else {
                    "auth network error".into()
                },
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "bluesky".into(),
                message: format!("auth HTTP {}", resp.status()),
            });
        }
        let body: CreateSessionResp = resp.json().await.map_err(|_| PirganoError::Provider {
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

    async fn search_with_jwt(
        &self,
        jwt: &str,
        q: &ProviderQuery,
    ) -> std::result::Result<Vec<RawHit>, u16> {
        let base = self.cfg.service_url.trim_end_matches('/');
        let url = format!("{base}/xrpc/app.bsky.feed.searchPosts");
        let links_only = matches!(q.category, pirgano_core::SearchCategory::Places);
        let limit = if links_only { 15 } else { q.limit.clamp(5, 15) }.to_string();
        let sort_mode = if links_only || q.freshness != pirgano_core::Freshness::Any {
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
            pirgano_core::SearchCategory::News
                | pirgano_core::SearchCategory::Places
                | pirgano_core::SearchCategory::Travel
                | pirgano_core::SearchCategory::Tech
                | pirgano_core::SearchCategory::General
                | pirgano_core::SearchCategory::Auto
        );
        let mut hits = map_bsky_posts(body.posts, promote_external, links_only);
        self.enrich_map_shortlinks(&mut hits).await;
        Ok(hits)
    }

    /// Zero-HTML HTTP `HEAD` redirect peek (`redirect::Policy::none()`, `content-length: 0`) for
    /// map short-links (`maps.app.goo.gl/` / `goo.gl/maps/`) returned in Bluesky search results.
    /// Reads ONLY the `Location:` response header so `web_search` returns the decoded place name,
    /// full postal address, and optional coordinates in 1 round-trip without calling `web_fetch`.
    async fn enrich_map_shortlinks(&self, hits: &mut [RawHit]) {
        let indices: Vec<usize> = hits
            .iter()
            .enumerate()
            .filter(|(_, h)| is_map_shortlink(&h.url))
            .map(|(i, _)| i)
            .take(3)
            .collect();
        if indices.is_empty() {
            return;
        }

        let resolved: Vec<(usize, Option<String>)> = stream::iter(indices)
            .map(|idx| {
                let url = hits[idx].url.clone();
                let client = self.no_redirect_client.clone();
                async move {
                    let loc = client.head(&url).send().await.ok().and_then(|r| {
                        r.headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|v| v.to_str().ok())
                            .map(String::from)
                    });
                    (idx, loc)
                }
            })
            .buffer_unordered(3)
            .collect()
            .await;

        for (idx, loc_opt) in resolved {
            if let Some(loc) = loc_opt {
                apply_map_url_metadata(&mut hits[idx], &loc);
            }
        }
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
                    self.search_with_jwt(&fresh, q)
                        .await
                        .map_err(|code| PirganoError::Provider {
                            provider: "bluesky".into(),
                            message: format!("HTTP {code}"),
                        })
                }
                Err(429) => Err(PirganoError::Provider {
                    provider: "bluesky".into(),
                    message: "rate_limited HTTP 429".into(),
                }),
                Err(code) => Err(PirganoError::Provider {
                    provider: "bluesky".into(),
                    message: format!("HTTP {code}"),
                }),
            }
        };

        tokio::time::timeout(Duration::from_millis(2_200), fut)
            .await
            .map_err(|_| PirganoError::Provider {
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
        "bsky.app/",
        "bsky.social/",
        "tenor.com/",
        "giphy.com/",
        "c.org/",
        "change.org/",
        "gofundme.com/",
        "ko-fi.com/",
        "patreon.com/",
        "youtube.com/",
        "youtu.be/",
        "tiktok.com/",
        "instagram.com/",
        "facebook.com/",
        "fb.com/",
        "twitter.com/",
        "x.com/",
        "t.co/",
        "amzn.to/",
        "amazon.com/",
        "amazon.es/",
        "open.spotify.com/",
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
/// Normalizes tracking parameters (`utm_*`, `fbclid`, etc.) via `pirgano_core::url_norm::normalize_url`.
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
                let clean_url = pirgano_core::url_norm::normalize_url(raw_uri)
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
                    let clean_url = pirgano_core::url_norm::normalize_url(raw_uri)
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

fn is_map_shortlink(url: &str) -> bool {
    let low = url.to_ascii_lowercase();
    low.contains("://maps.app.goo.gl/") || low.contains("://goo.gl/maps/")
}

fn apply_map_url_metadata(hit: &mut RawHit, map_url: &str) {
    let Some((name, address, coords)) = parse_map_redirect_url(map_url) else {
        return;
    };
    hit.title = name.clone();
    let mut place = hit.place.take().unwrap_or_default();
    if let Some(ref addr) = address {
        place.address = Some(addr.clone());
    }
    if let Some((lat, lon)) = coords {
        place.lat = Some(lat);
        place.lon = Some(lon);
    }
    hit.place = Some(place);

    let prefix = match address {
        Some(ref addr) => format!("[Place: {name} — {addr}] "),
        None => format!("[Place: {name}] "),
    };
    if !hit.snippet.starts_with("[Place:") {
        hit.snippet = format!("{prefix}{}", hit.snippet);
    }
}

fn extract_embed_images_and_alts(embed: Option<&serde_json::Value>) -> (Vec<String>, Vec<String>) {
    let mut urls = Vec::new();
    let mut alts = Vec::new();
    let Some(img_arr) = embed
        .and_then(|e| {
            e.get("images")
                .or_else(|| e.get("media").and_then(|m| m.get("images")))
        })
        .and_then(|v| v.as_array())
    else {
        return (urls, alts);
    };
    for im in img_arr.iter().take(4) {
        if let Some(u) = im
            .get("fullsize")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        {
            urls.push(u.to_string());
        }
        if let Some(a) = im
            .get("alt")
            .and_then(|v| v.as_str())
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| s.chars().count() >= 4)
        {
            alts.push(a.chars().take(160).collect());
        }
    }
    (urls, alts)
}

fn extract_quoted_post_text(embed: Option<&serde_json::Value>) -> Option<String> {
    let rec = embed.and_then(|e| e.get("record"))?;
    let val = rec
        .get("value")
        .or_else(|| rec.get("record").and_then(|r| r.get("value")))?;
    let txt: String = val
        .get("text")
        .and_then(|t| t.as_str())?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if txt.is_empty() {
        None
    } else {
        Some(txt.chars().take(180).collect())
    }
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
        let clean_text: String = p
            .record
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let ext = extract_best_external_link(&p);
        let (img_urls, img_alts) = extract_embed_images_and_alts(p.embed.as_ref());
        let quoted_text = extract_quoted_post_text(p.embed.as_ref());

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
            // Bluesky posts max out at ~300 graphemes; keep full text so native names/addresses aren't cut off.
            body_parts.push(clean_text.chars().take(420).collect::<String>());
        }
        if !img_alts.is_empty() {
            body_parts.push(format!("Photo alt: {}", img_alts.join("; ")));
        }
        if let Some(ref qt) = quoted_text {
            body_parts.push(format!("Quoted: \"{qt}\""));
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

        let place = if !img_urls.is_empty() {
            Some(PlaceMetadata {
                images: img_urls,
                ..PlaceMetadata::default()
            })
        } else {
            None
        };

        let mut hit = RawHit {
            url: url.clone(),
            title,
            snippet,
            published_at,
            social: None,
            place,
        };
        // If the link is already a full `/maps/place/...` URL, decode it immediately in 0ms.
        apply_map_url_metadata(&mut hit, &url);
        out.push(hit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_at_uri_and_bsky_posts() {
        assert_eq!(
            at_uri_to_web_url(
                "at://did:plc:abc123/app.bsky.feed.post/3kxyz",
                "alice.bsky.social"
            )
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
        assert_eq!(
            hits[0].url,
            "https://bsky.app/profile/alice.bsky.social/post/3kxyz"
        );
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
        assert_eq!(
            hits[1].url,
            "https://www.ilfattoquotidiano.it/2025/08/11/quintilio"
        );
        assert_eq!(hits[1].title, "Quintilio Alghero article");
    }

    #[test]
    fn enriches_full_text_image_alts_quotes_and_map_metadata_without_web_fetch() {
        let raw: BskySearchResp = serde_json::from_str(
            r#"{
                "posts": [
                    {
                        "uri": "at://did:plc:5/app.bsky.feed.post/5",
                        "author": {"handle": "foodie.bsky.social", "displayName": "Foodie"},
                        "record": {
                            "text": "Highlight of Osaka was definitely Johnny's Karaage Bar Restaurant Shinsekai ジョニーのからあげ 新世界通天閣 居酒屋バル with crispy fried chicken!",
                            "facets": [{"features": [{"$type": "app.bsky.richtext.facet#link", "uri": "https://www.google.com/maps/place/Johnny's+Karaage+Bar+Restaurant+Shinsekai,+1+Chome-4-6+Ebisuhigashi,+Naniwa+Ward,+Osaka,+556-0002,+Japan/@34.649638,135.503824,17z"}]}]
                        },
                        "embed": {
                            "images": [{"fullsize": "https://cdn.bsky.app/img/feed_fullsize/plain/karaage.jpg", "alt": "Plate of fresh karaage and lemon sour in Shinsekai"}],
                            "record": {"value": {"text": "Looking for Osaka food recs!"}}
                        }
                    }
                ]
            }"#,
        )
        .unwrap();
        let hits = map_bsky_posts(raw.posts, true, false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Johnny's Karaage Bar Restaurant Shinsekai");
        assert!(hits[0].snippet.contains("ジョニーのからあげ"));
        assert!(
            hits[0]
                .snippet
                .contains("Photo alt: Plate of fresh karaage")
        );
        assert!(
            hits[0]
                .snippet
                .contains("Quoted: \"Looking for Osaka food recs!\"")
        );
        assert!(hits[0].snippet.contains("1 Chome-4-6 Ebisuhigashi"));
        let place = hits[0].place.as_ref().expect("place metadata populated");
        assert_eq!(
            place.address.as_deref(),
            Some("1 Chome-4-6 Ebisuhigashi, Naniwa Ward, Osaka, 556-0002, Japan")
        );
        assert_eq!(place.lat, Some(34.649638));
        assert_eq!(place.lon, Some(135.503824));
        assert_eq!(place.images.len(), 1);
    }
}
