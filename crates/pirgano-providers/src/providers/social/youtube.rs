use super::RawHit;
use serde_json::Value;
use std::collections::HashSet;

fn text(v: &Value) -> String {
    if let Some(s) = v["simpleText"].as_str().or_else(|| v["content"].as_str()) {
        return s.to_owned();
    }
    v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["text"].as_str())
        .collect()
}

fn hit(item: &Value) -> Option<RawHit> {
    let (id, title, parts) = if let Some(v) = item.get("videoRenderer") {
        (
            v["videoId"].as_str()?,
            text(&v["title"]),
            vec![
                text(&v["ownerText"]),
                text(&v["viewCountText"]),
                text(&v["publishedTimeText"]),
                text(&v["lengthText"]),
                text(&v["detailedMetadataSnippets"][0]["snippetText"]),
            ],
        )
    } else if let Some(v) = item.get("reelItemRenderer") {
        (
            v["videoId"].as_str()?,
            text(&v["headline"]),
            vec![text(&v["viewCountText"])],
        )
    } else if let Some(v) = item.get("shortsLockupViewModel") {
        let id = v
            .pointer("/onTap/innertubeCommand/reelWatchEndpoint/videoId")
            .or_else(|| v.pointer("/onTap/innertubeCommand/watchEndpoint/videoId"))
            .and_then(Value::as_str)?;
        let overlay = &v["overlayMetadata"];
        (
            id,
            text(&overlay["primaryText"]),
            vec![text(&overlay["secondaryText"])],
        )
    } else {
        let v = item.get("lockupViewModel")?;
        if v["contentType"] != "LOCKUP_CONTENT_TYPE_VIDEO" {
            return None;
        }
        let m = v.pointer("/metadata/lockupMetadataViewModel")?;
        let parts = m
            .pointer("/metadata/contentMetadataViewModel/metadataRows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|r| r["metadataParts"].as_array().into_iter().flatten())
            .map(|p| {
                p["accessibilityLabel"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| text(&p["text"]))
            })
            .collect();
        (v["contentId"].as_str()?, text(&m["title"]), parts)
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || title.trim().is_empty()
    {
        return None;
    }
    let summary = parts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let author = item.get("videoRenderer").map(|v| text(&v["ownerText"]));
    Some(super::pages::credit(
        RawHit::simple(
            format!("https://www.youtube.com/watch?v={id}"),
            title,
            summary,
            None,
        ),
        super::Youtube,
        author,
    ))
}

pub(super) fn assigned_json(html: &str, name: &str) -> Option<Value> {
    html.match_indices(name).find_map(|(pos, key)| {
        let s = &html[pos + key.len()..];
        let json = s.trim_start().strip_prefix('=')?.trim_start();
        serde_json::Deserializer::from_str(json)
            .into_iter::<Value>()
            .next()?
            .ok()
    })
}

// Only primary search results or the selected channel tab, never sidebar recommendations.
pub(super) fn parse(html: &str, limit: usize) -> Vec<RawHit> {
    let Some(data) = assigned_json(html, "ytInitialData") else {
        return Vec::new();
    };
    let contents = &data["contents"];
    let results = contents
        .pointer("/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|s| {
            s.pointer("/itemSectionRenderer/contents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        });
    let results = results.flat_map(|item| {
        std::iter::once(item).chain(
            item.pointer("/reelShelfRenderer/items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
    });
    let channel_name = data
        .pointer("/metadata/channelMetadataRenderer/title")
        .and_then(Value::as_str);
    let channel = contents
        .pointer("/twoColumnBrowseResultsRenderer/tabs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t["tabRenderer"]["selected"] == true)
        .flat_map(|t| {
            t.pointer("/tabRenderer/content/richGridRenderer/contents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|i| i.pointer("/richItemRenderer/content"));
    let mut seen = HashSet::new();
    results
        .filter_map(hit)
        .chain(channel.filter_map(hit).map(|result| {
            if result.social.as_ref().is_some_and(|s| s.author.is_none())
                && let Some(name) = channel_name
            {
                return super::pages::credit(result, super::Youtube, Some(name.to_owned()));
            }
            result
        }))
        .filter(|v| seen.insert(v.url.clone()))
        .take(limit)
        .collect()
}

#[test]
fn public_results_only() {
    let v = serde_json::json!({"videoRenderer":{"videoId":"0123456789A","title":{"runs":[{"text":"Hello"}]},"ownerText":{"simpleText":"User"}}});
    let data = serde_json::json!({"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[{"adSlotRenderer":v},v,v]}}]}}}}});
    let html = format!("<script>var ytInitialData = {data};</script>");
    let results = parse(&html, 8);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].snippet, "User");
    assert_eq!(results[0].title, "Hello");
    assert!(parse(&html, 0).is_empty());
}

#[test]
fn shorts_shelves_keep_primary_results_and_deduplicate_watch_urls() {
    let short = serde_json::json!({"shortsLockupViewModel":{
        "onTap":{"innertubeCommand":{"reelWatchEndpoint":{"videoId":"abcdefghij_"}}},
        "overlayMetadata":{"primaryText":{"content":"Tokyo"},"secondaryText":{"content":"220 views"}}
    }});
    let reel = serde_json::json!({"reelItemRenderer":{"videoId":"0123456789A","headline":{"simpleText":"Hiroshima"}}});
    let shelf = serde_json::json!({"reelShelfRenderer":{"items":[short,reel,short,
        {"reelItemRenderer":{"videoId":"invalid","headline":{"simpleText":"Invalid"}}}] }});
    let data = serde_json::json!({"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[shelf]}}]}}}}});
    let results = parse(&format!("ytInitialData = {data};"), 10);
    assert_eq!(results.len(), 2);
    assert_eq!(
        results[0].url,
        "https://www.youtube.com/watch?v=abcdefghij_"
    );
    assert_eq!(results[0].snippet, "220 views");
    assert_eq!(results[1].title, "Hiroshima");
}
