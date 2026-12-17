use super::*;
use anyhow::{Context, Result, bail, ensure};
use std::sync::LazyLock;
const V1: &str = "pirgano.media.v1";
const V2: &str = "pirgano.media.v2";
pub fn check_public_fields(doc: &V) -> Result<()> {
    static HOST: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:\.ytimg\.com|img\.youtube\.com|www\.youtube\.com/api/timedtext|\.(?:googlevideo|cdninstagram|fbcdn)\.(?:com|net)|v16-webapp-prime\.tiktok\.com|\.tiktokcdn(?:-us|-eu)?\.com)\.?[/:?#\\]").unwrap()
    });
    let mut raw = doc.to_string();
    for _ in 0..5 {
        ensure!(
            !HOST.is_match(&raw),
            "temporary media URL in public metadata"
        );
        let s = percent_encoding::percent_decode_str(&raw).decode_utf8_lossy();
        let decoded = html_escape::decode_html_entities(&s);
        if raw == decoded {
            return Ok(());
        }
        raw = decoded.into_owned();
    }
    bail!("excessively encoded metadata")
}
pub fn handoff(doc: &V, media: &V) -> Result<V> {
    check_public_fields(doc)?;
    let mut result = summary(doc, media);
    result["post"] = doc.clone();
    result["resources"] = media
        .get("items")
        .cloned()
        .unwrap_or_else(|| json!([item(&media["duration"])]));
    if doc["platform"] == "tiktok" {
        result["kind"] = json!(V1);
        result["media_url"] = media["url"].clone();
        result["duration"] = media["duration"].clone();
        result.as_object_mut().unwrap().remove("default_item");
    } else {
        result["kind"] = json!(V2);
    }
    Ok(result)
}
fn validate_resources(key: &[String], resources: &V) -> Result<()> {
    let items = resources.as_array().context("missing resources")?;
    ensure!(
        (1..=if key[0] == "instagram" { 20 } else { 1 }).contains(&items.len()),
        "invalid resource list"
    );
    for e in items {
        ensure!(
            e.get("duration").is_some()
                && e.as_object()
                    .is_some_and(|o| o.iter().all(|(k, v)| match k.as_str() {
                        "duration" => v.is_null() || matches!(v.as_u64(), Some(1..=604800)),
                        "variants" => v.as_array().is_some_and(|a| a.len() <= 64),
                        "image" => key[0] == "instagram" && v == true,
                        "server_abr" => key[0] == "youtube" && v == true,
                        "player_heights" =>
                            key[0] == "youtube"
                                && v.as_array().is_some_and(|ns| ns.len() <= 64
                                    && ns.iter().all(|n| matches!(n.as_u64(), Some(1..=16384)))),
                        "embeddable" => key[0] == "youtube" && v.is_boolean(),
                        _ => false,
                    })),
            "invalid resource item"
        );
        for row in e["variants"].as_array().context("missing variants")? {
            let kind = row["kind"].as_str().context("missing media type")?;
            ensure!(
                (e["image"] != true || kind == "thumbnail")
                    && (key[0] != "tiktok" || kind == "thumbnail")
                    && allowed(
                        &key[0],
                        &key[1],
                        kind,
                        row["url"].as_str().context("no link")?
                    )
                    && row
                        .as_object()
                        .unwrap()
                        .iter()
                        .all(|(k, v)| match k.as_str() {
                            "kind" | "url" => true,
                            "width" | "height" | "bitrate" =>
                                matches!(v.as_u64(), Some(1..=2147483647)),
                            _ => false,
                        }),
                "invalid media variant or host"
            );
        }
    }
    Ok(())
}
fn strings(row: &V, keys: &[&str]) -> bool {
    row.as_object().is_some_and(|o| {
        o.iter()
            .all(|(k, v)| keys.contains(&k.as_str()) && (v.is_string() || v.is_null()))
    })
}
fn validate_post(doc: &V) -> Result<()> {
    ensure!(
        doc["description"].is_string() && doc["captured_at"].is_string(),
        "missing post fields"
    );
    for key in [
        "author",
        "title",
        "language",
        "published_at",
        "comment_source",
    ] {
        ensure!(
            doc[key].is_null() || doc[key].is_string(),
            "invalid metadata"
        );
    }
    for key in ["warnings", "stickers", "mentions", "hashtags"] {
        ensure!(
            doc[key]
                .as_array()
                .is_some_and(|a| a.iter().all(V::is_string)),
            "invalid list"
        );
    }
    ensure!(
        doc["metrics"]
            .as_object()
            .is_some_and(|o| o.values().all(V::is_u64)),
        "invalid metrics"
    );
    ensure!(
        doc["tracks"].as_array().is_some_and(|a| a
            .iter()
            .all(|t| strings(t, &["language", "kind", "format"]))),
        "invalid track"
    );
    if let Some(s) = doc.get("subtitle_source") {
        ensure!(
            strings(s, &["language", "kind", "format", "sha256"]),
            "invalid subtitle source"
        );
    }
    if let Some(c) = doc.get("comments") {
        ensure!(
            c.as_array()
                .is_some_and(|a| a.len() <= 500
                    && a.iter().all(|r| r["text"].is_string()
                        && strings(r, &["id", "parent_id", "text", "author"]))),
            "invalid comments"
        );
    }
    if let Some(c) = doc.get("subtitles") {
        ensure!(c.as_array().is_some_and(|a|a.len()<=20000&&a.iter().all(|r|r["text"].is_string()&&r.as_object().is_some_and(|o|o.len()==3)&&matches!((r["start_ms"].as_u64(),r["end_ms"].as_u64()),(Some(s),Some(e)) if s<e&&e<=604800000))),"invalid subtitles");
    }
    check_public_fields(doc)
}
pub fn read_input(data: &V, pick: Option<usize>) -> Result<(String, Option<V>, V)> {
    ensure!(data.is_object(), "expected a JSON object");
    if !matches!(data["kind"].as_str(), Some(V1 | V2)) {
        ensure!(
            data.get("kind").is_none() && data["availability"] != "advertised",
            "expected a supported --resolve handoff"
        );
        let selected = if let Some(results) = data.get("results") {
            let n = pick
                .unwrap_or(1)
                .checked_sub(1)
                .context("use a 1-based position")?;
            results
                .get(n)
                .context("no search result at this position")?
        } else {
            ensure!(pick.is_none(), "--pick requires search results");
            data
        };
        let url = selected["url"]
            .as_str()
            .or_else(|| selected["source"].as_str())
            .filter(|s| s.starts_with("https://"))
            .context("expected HTTPS URL")?;
        return Ok((url.to_owned(), None, json!({})));
    }
    ensure!(pick.is_none(), "--pick requires search results");
    let url = data["source"].as_str().context("missing source")?;
    let key = crate::pages::identity(url)?;
    let mut post = data["post"].clone();
    ensure!(
        post["source"] == url && post["post_id"] == key[1] && post["platform"] == key[0],
        "invalid handoff identity"
    );
    let link = &data["media_url"];
    let mut media = json!({});
    if data["kind"] == V1 {
        ensure!(
            key[0] == "tiktok"
                && !url.contains('?')
                && (link.is_null()
                    || (link.as_str().is_some_and(media_link)
                        && post["author"]
                            .as_str()
                            .is_some_and(|s| s.to_lowercase() == format!("@{}", key[2])))),
            "invalid TikTok handoff"
        );
        ensure!(
            data["duration"].is_null() || matches!(data["duration"].as_u64(), Some(0..=604800)),
            "invalid duration"
        );
        media["duration"] = data["duration"].clone();
        media["url"] = link.clone();
    } else {
        ensure!(
            data["platform"] == key[0]
                && link.is_null()
                && match key[0].as_str() {
                    "youtube" => url == format!("https://www.youtube.com/watch?v={}", key[1]),
                    "instagram" => !url.contains('?'),
                    _ => false,
                },
            "invalid source"
        );
        let n = data
            .get("default_item")
            .map_or(Some(1), V::as_u64)
            .context("invalid item")?;
        ensure!(
            n > 0 && n <= rows(&data["resources"]).count() as u64,
            "invalid carousel position"
        );
        media["default_item"] = json!(n);
    }
    if data.get("resources").is_some() || data["kind"] == V2 {
        validate_resources(&key, &data["resources"])?;
        media["items"] = data["resources"].clone();
    }
    post.as_object_mut().context("bad post")?.retain(|k, _| {
        matches!(
            k.as_str(),
            "source"
                | "platform"
                | "post_id"
                | "author"
                | "title"
                | "description"
                | "language"
                | "published_at"
                | "metrics"
                | "stickers"
                | "hashtags"
                | "mentions"
                | "tracks"
                | "comments"
                | "comment_source"
                | "subtitles"
                | "subtitle_source"
                | "warnings"
                | "captured_at"
        )
    });
    validate_post(&post)?;
    post["origin"] = json!("pipeline");
    post["warnings"].as_array_mut().unwrap().push(json!(
        "User-supplied pipeline input. Media association is unverified."
    ));
    Ok((url.to_owned(), Some(post), media))
}
