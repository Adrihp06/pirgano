use super::{RawHit, Site, Site::*, handle, youtube};
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

fn meta(doc: &Html, selector: &str) -> Option<String> {
    let v = doc
        .select(&Selector::parse(selector).ok()?)
        .next()?
        .value()
        .attr("content")?
        .trim();
    (!v.is_empty()).then(|| v.to_owned())
}

fn open_graph(site: Site, url: &Url, doc: &Html) -> Option<RawHit> {
    let title = meta(doc, "meta[property='og:title']")?;
    let description = meta(doc, "meta[property='og:description']")?;
    if title == "Instagram" || title == "YouTube" {
        return None;
    }
    if site == Instagram {
        // Login walls and arbitrary /popular/ slugs also return HTTP 200.
        let canonical = doc
            .select(&Selector::parse("link[rel=canonical]").ok()?)
            .next()?
            .value()
            .attr("href")?;
        let canonical = Url::parse(canonical).ok()?;
        if !site.accepts(&canonical)
            || !canonical
                .path()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(url.path().trim_end_matches('/'))
        {
            return None;
        }
        if url.path().starts_with("/popular/") && !title.contains(" • ") {
            return None;
        }
    }
    let published = meta(doc, "meta[itemprop='datePublished']").and_then(|date| date.parse().ok());
    Some(RawHit::simple(
        url.to_string(),
        title,
        description,
        published,
    ))
}

fn metrics(v: &Value, fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .filter_map(|(key, label)| v[key].as_u64().map(|n| format!("{n} {label}")))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn video(item: &Value) -> Option<RawHit> {
    let author = item.pointer("/author/uniqueId")?.as_str()?;
    let id = item["id"].as_str()?;
    if !handle(author) || id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let date = item["createTime"]
        .as_i64()
        .or_else(|| item["createTime"].as_str()?.parse().ok())
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0));
    let caption = item["desc"].as_str().unwrap_or_default();
    let stats = metrics(
        &item["stats"],
        &[
            ("playCount", "views"),
            ("diggCount", "likes"),
            ("commentCount", "comments"),
            ("shareCount", "shares"),
        ],
    );
    Some(RawHit::simple(
        format!("https://www.tiktok.com/@{author}/video/{id}"),
        format!(
            "@{author} · {}",
            caption.chars().take(160).collect::<String>()
        ),
        stats,
        date,
    ))
}

fn tiktok(url: &Url, doc: &Html, limit: usize) -> Vec<RawHit> {
    let selector = Selector::parse("script#__UNIVERSAL_DATA_FOR_REHYDRATION__").unwrap();
    let Some(data) = doc
        .select(&selector)
        .next()
        .and_then(|s| s.text().next())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return vec![];
    };
    let scope = &data["__DEFAULT_SCOPE__"];
    if url.path().contains("/video/") {
        return scope["webapp.video-detail"]
            .pointer("/itemInfo/itemStruct")
            .and_then(video)
            .filter(|v| {
                v.url
                    .eq_ignore_ascii_case(url.as_str().trim_end_matches('/'))
            })
            .into_iter()
            .collect();
    }
    if let Some(user) = url.path().strip_prefix("/@") {
        let info = &scope["webapp.user-detail"]["userInfo"];
        if !info["user"]["uniqueId"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(user))
        {
            return vec![];
        }
        let stats = metrics(
            &info["stats"],
            &[
                ("followerCount", "followers"),
                ("videoCount", "videos"),
                ("heartCount", "likes"),
            ],
        );
        let bio = info["user"]["signature"].as_str().unwrap_or_default();
        let name = info["user"]["nickname"].as_str().unwrap_or_default();
        return vec![RawHit::simple(
            url.to_string(),
            format!("{name} (@{user})"),
            format!("{stats} {bio}").trim().to_owned(),
            None,
        )];
    }
    let mut ids = HashSet::new();
    scope["webapp.search"]["itemList"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(video)
        .filter(|v| ids.insert(v.url.clone()))
        .take(limit)
        .collect()
}

fn reddit(url: &Url, doc: &Html, limit: usize) -> Vec<RawHit> {
    let mut seen = HashSet::new();
    let thread = url.path().contains("/comments/");
    let selector =
        Selector::parse("shreddit-post, a[data-testid=post-title], shreddit-comment").unwrap();
    let body = Selector::parse("[slot=comment], [slot=text-body]").unwrap();
    doc.select(&selector)
        .filter_map(|el| {
            let node = el.value();
            let link = url
                .join(node.attr("permalink").or_else(|| node.attr("href"))?)
                .ok()?;
            if !Reddit.accepts(&link) || !link.path().contains("/comments/") {
                return None;
            }
            if thread
                && link
                    .path()
                    .split('/')
                    .take(5)
                    .ne(url.path().split('/').take(5))
            {
                return None;
            }
            let title = if node.name() == "shreddit-comment" {
                if !thread {
                    return None;
                }
                format!("Comment by u/{}", node.attr("author")?)
            } else {
                node.attr("post-title")
                    .map(str::to_owned)
                    .unwrap_or_else(|| el.text().collect::<String>().trim().to_owned())
            };
            if title.is_empty() || !seen.insert(link.path().to_string()) {
                return None;
            }
            let text = el
                .select(&body)
                .next()
                .map(|s| s.text().collect::<String>())
                .unwrap_or_default();
            let date = node.attr("created-timestamp").and_then(|v| v.parse().ok());
            Some(RawHit::simple(
                link.to_string(),
                title,
                text.trim().chars().take(500).collect(),
                date,
            ))
        })
        .take(limit)
        .collect()
}

pub(super) fn parse(site: Site, url: &Url, html: &str, limit: usize) -> Vec<RawHit> {
    if limit == 0 {
        return vec![];
    }
    if site == Youtube && url.path() != "/watch" {
        return youtube::parse(html, limit);
    }
    let doc = Html::parse_document(html);
    match site {
        Tiktok => tiktok(url, &doc, limit),
        Reddit => reddit(url, &doc, limit),
        Instagram | Youtube => open_graph(site, url, &doc).into_iter().collect(),
    }
}

fn counter(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

// Count only exact, page-supplied metrics. Indexed text and approximate labels
// such as "1.2M views" are not evidence for a creator baseline.
pub(super) fn video_metrics(site: Site, url: &Url, html: &str) -> Option<super::index::Metrics> {
    let (author, views) = match site {
        Tiktok if url.path().contains("/video/") => {
            let doc = Html::parse_document(html);
            let selector = Selector::parse("script#__UNIVERSAL_DATA_FOR_REHYDRATION__").ok()?;
            let data: Value =
                serde_json::from_str(doc.select(&selector).next()?.text().next()?).ok()?;
            let item =
                data.pointer("/__DEFAULT_SCOPE__/webapp.video-detail/itemInfo/itemStruct")?;
            if !video(item)?.url.eq_ignore_ascii_case(url.as_str()) {
                return None;
            }
            (
                item.pointer("/author/uniqueId")?
                    .as_str()?
                    .to_ascii_lowercase(),
                counter(item.pointer("/stats/playCount")?)?,
            )
        }
        Youtube if url.path() == "/watch" => {
            let data = html
                .match_indices("ytInitialPlayerResponse")
                .find_map(|(pos, key)| {
                    let raw = html[pos + key.len()..]
                        .trim_start()
                        .strip_prefix('=')?
                        .trim_start();
                    serde_json::Deserializer::from_str(raw)
                        .into_iter::<Value>()
                        .next()?
                        .ok()
                })?;
            let video = data.get("videoDetails")?;
            let id = video["videoId"].as_str()?;
            if !url.query_pairs().any(|(k, v)| k == "v" && v == id) {
                return None;
            }
            (
                video["channelId"].as_str()?.to_string(),
                counter(&video["viewCount"])?,
            )
        }
        _ => return None,
    };
    (handle(&author) && views >= 0).then_some(super::index::Metrics { author, views })
}
