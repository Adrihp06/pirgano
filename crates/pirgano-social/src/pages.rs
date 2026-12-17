//! Extract only the requested public item, never a recommended post.

pub mod html;
pub mod instagram;
pub mod url;
pub mod util;
pub mod youtube;

pub use instagram::{find_post, private};
pub use url::{identity, urljoin};

use crate::pages::html::Page;
use crate::pages::util::{
    array, date, first_truthy, get, get_opt, integer, integer_digits, is_py_word, nullable_string,
    push_field, py_or_last, py_str, py_strip, py_truthy, replace_metrics, set_field, set_metric,
    string,
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;

pub fn embedded_comments(rows: &Value, video_id: &str, limit: usize) -> Value {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    visit_embedded(rows, None, 0, video_id, limit, &mut out, &mut seen);
    Value::Array(out)
}

fn visit_embedded(
    items: &Value,
    parent: Option<&str>,
    depth: usize,
    video_id: &str,
    limit: usize,
    out: &mut Vec<Value>,
    seen: &mut HashSet<String>,
) {
    if depth > 12 {
        return;
    }
    for raw_row in array(Some(items)) {
        if out.len() >= limit {
            return;
        }
        let row = match get(raw_row, &["node"]) {
            Some(node) if py_truthy(node) => node,
            _ => raw_row,
        };
        let Some(row_obj) = row.as_object() else {
            continue;
        };
        let aweme_ok = match row_obj.get("aweme_id") {
            Some(value) => py_str(value) == video_id,
            None => true,
        };
        if !aweme_ok {
            continue;
        }
        let chosen_key = first_truthy([row_obj.get("cid"), row_obj.get("id"), row_obj.get("pk")]);
        let key = chosen_key.map(py_str).unwrap_or_default();
        let text = string(row_obj.get("text"));
        if key.is_empty() || text.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.insert(key.clone());
        let owner = first_truthy([row_obj.get("user"), row_obj.get("owner")]);
        let author_sel = first_truthy([
            get_opt(owner, &["uniqueId"]),
            get_opt(owner, &["unique_id"]),
            get_opt(owner, &["username"]),
        ]);
        let author = {
            let primary = string(author_sel);
            if !primary.is_empty() {
                primary.to_owned()
            } else {
                string(row_obj.get("author")).to_owned()
            }
        };
        let author_value = if author.is_empty() {
            Value::Null
        } else {
            Value::String(author)
        };
        let reply = first_truthy([row_obj.get("reply_id"), row_obj.get("parent_id")]);
        let parent_value = if let Some(parent) = parent {
            Value::String(parent.to_owned())
        } else if let Some(reply) = reply {
            let reply_text = py_str(reply);
            if reply_text != "0" {
                Value::String(reply_text)
            } else {
                Value::Null
            }
        } else {
            Value::Null
        };
        out.push(json!({
            "id": key,
            "parent_id": parent_value,
            "text": text,
            "author": author_value,
        }));
        let children = first_truthy([
            row_obj.get("reply_comment"),
            row_obj.get("replies"),
            get(row, &["edge_threaded_comments", "edges"]),
        ]);
        if let Some(children) = children {
            visit_embedded(children, Some(&key), depth + 1, video_id, limit, out, seen);
        }
    }
}

fn parse_tiktok(
    page: &Page,
    doc: &mut Value,
    key: &[String],
    limit: usize,
    media: &mut Value,
) -> Result<bool> {
    for data in page.objects(None) {
        let detail = get(&data, &["__DEFAULT_SCOPE__", "webapp.video-detail"]);
        let item_value = py_or_last([
            get_opt(detail, &["itemInfo", "itemStruct"]),
            get(&data, &["props", "pageProps", "itemInfo", "itemStruct"]),
            get(&data, &["ItemModule", key[1].as_str()]),
            get(&data, &["itemStruct"]),
        ]);
        let Some(item) = item_value else {
            continue;
        };
        if !item.is_object() {
            continue;
        }
        let author_value = get(item, &["author", "uniqueId"]);
        let author = if author_value.is_some_and(py_truthy) {
            string(author_value).to_owned()
        } else {
            string(get(item, &["author"])).to_owned()
        };
        let id_text = match get(item, &["id"]) {
            Some(value) => py_str(value),
            None => "None".to_owned(),
        };
        if id_text != key[1] || util::casefold(&author) != key[2] {
            bail!("TikTok author or item mismatch");
        }
        set_field(doc, "author", Value::String(format!("@{author}")));
        set_field(
            doc,
            "description",
            Value::String(string(get(item, &["desc"])).to_owned()),
        );
        let language = string(get(item, &["textLanguage"])).to_owned();
        set_field(doc, "language", nullable_string(&language));
        let published = date(get(item, &["createTime"]));
        set_field(
            doc,
            "published_at",
            published.map(Value::String).unwrap_or(Value::Null),
        );
        let private = first_truthy([get(item, &["privateItem"]), get(item, &["secret"])]);
        if private.is_none() {
            crate::resources::tiktok(item, media);
        }
        for (destination, source) in [
            ("views", "playCount"),
            ("likes", "diggCount"),
            ("shares", "shareCount"),
            ("saves", "collectCount"),
            ("comments", "commentCount"),
        ] {
            for field in ["statsV2", "stats"] {
                if let Some(n) = integer(get(item, &[field, source])) {
                    set_metric(doc, destination, n);
                    break;
                }
            }
        }
        for group in array(get(item, &["stickersOnItem"])) {
            for line in array(get(group, &["stickerText"])) {
                if !py_strip(string(Some(line))).is_empty() {
                    push_field(doc, "stickers", line.clone());
                }
            }
        }
        for obj in array(get(item, &["textExtra"])) {
            let tag = string(get(obj, &["hashtagName"]));
            if !tag.is_empty() {
                push_field(doc, "hashtags", Value::String(tag.to_owned()));
            }
            let name = string(get(obj, &["userUniqueId"]));
            if !name.is_empty() {
                push_field(doc, "mentions", Value::String(name.to_owned()));
            }
        }
        for obj in array(get(item, &["video", "subtitleInfos"])) {
            if !obj.is_object() {
                continue;
            }
            let language = string(get(obj, &["LanguageCodeName"])).to_owned();
            let kind = string(get(obj, &["Source"])).to_owned();
            let format = string(get(obj, &["Format"])).to_owned();
            let url = string(first_truthy([
                get(obj, &["Url"]),
                get(obj, &["URL"]),
                get(obj, &["url"]),
            ]))
            .to_owned();
            let url_value = if url.is_empty() {
                Value::Null
            } else {
                Value::String(url)
            };
            push_field(
                doc,
                "tracks",
                json!({
                    "language": language,
                    "kind": kind,
                    "format": format,
                    "url": url_value,
                }),
            );
        }
        if limit > 0 {
            let comment_rows =
                first_truthy([get(item, &["comments"]), get_opt(detail, &["comments"])]);
            let comments = embedded_comments(comment_rows.unwrap_or(&Value::Null), &key[1], limit);
            set_field(doc, "comments", comments);
        }
        return Ok(true);
    }
    Ok(false)
}

fn parse_reddit(page: &Page, doc: &mut Value, key: &[String], limit: usize) -> Result<bool> {
    let mut found = false;
    for row in &page.reddit {
        let attr = |name: &str| row.attrs.get(name).map(String::as_str);
        let permalink = attr("permalink").unwrap_or("");
        let href = urljoin("https://www.reddit.com/", permalink).map_err(anyhow::Error::msg)?;
        let parsed_key = match identity(&href) {
            Ok(parsed) => parsed,
            Err(_) => continue,
        };
        if parsed_key != *key {
            continue;
        }
        let text = row.chunks.join(" ");
        if row.post {
            found = true;
            set_field(
                doc,
                "title",
                attr("post-title")
                    .map(|s| Value::String(s.to_owned()))
                    .unwrap_or(Value::Null),
            );
            set_field(
                doc,
                "author",
                attr("author")
                    .map(|s| Value::String(s.to_owned()))
                    .unwrap_or(Value::Null),
            );
            set_field(doc, "description", Value::String(text));
            let created = attr("created-timestamp").map(|s| Value::String(s.to_owned()));
            let published = date(created.as_ref());
            set_field(
                doc,
                "published_at",
                published.map(Value::String).unwrap_or(Value::Null),
            );
            let mut metrics = Vec::new();
            if let Some(n) = attr("comment-count").and_then(integer_digits) {
                metrics.push(("comments", n));
            }
            if let Some(n) = attr("score").and_then(integer_digits) {
                metrics.push(("score", n));
            }
            replace_metrics(doc, metrics);
        } else if !text.is_empty()
            && doc
                .get("comments")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
                < limit
        {
            let parent = match attr("parentid") {
                Some(parentid) if !parentid.is_empty() => Some(parentid.to_owned()),
                _ => row.parent.clone(),
            };
            let id = match attr("thingid") {
                Some(thingid) if !thingid.is_empty() => thingid.to_owned(),
                _ => {
                    let path = url::split_url(&href, None)
                        .map(|split| split.path)
                        .unwrap_or_default();
                    path.trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .to_owned()
                }
            };
            let comment = json!({
                "id": id,
                "parent_id": parent,
                "author": attr("author"),
                "text": text,
            });
            push_field(doc, "comments", comment);
        }
    }
    Ok(found)
}

fn extract_terms(doc: &mut Value, label: &str, marker: char, allow_dot: bool) {
    let description = doc
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let chars: Vec<char> = description.chars().collect();
    let mut terms = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == marker {
            let boundary = i == 0 || !(is_py_word(chars[i - 1]) || chars[i - 1] == '.');
            if boundary {
                let mut j = i + 1;
                while j < chars.len() && (is_py_word(chars[j]) || (allow_dot && chars[j] == '.')) {
                    j += 1;
                }
                if j > i + 1 {
                    let raw: String = chars[i + 1..j].iter().collect();
                    let trimmed = raw.trim_end_matches('.');
                    terms.push(trimmed.to_owned());
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    let mut seen = HashSet::new();
    let mut combined = Vec::new();
    if let Some(rows) = doc.get(label).and_then(Value::as_array) {
        for row in rows {
            if let Value::String(text) = row
                && seen.insert(text.clone())
            {
                combined.push(text.clone());
            }
        }
    }
    for term in terms {
        if seen.insert(term.clone()) {
            combined.push(term);
        }
    }
    set_field(
        doc,
        label,
        Value::Array(combined.into_iter().map(Value::String).collect()),
    );
}

pub fn parse_page(
    url: &str,
    html: &str,
    comments: bool,
    max_comments: usize,
    media: &mut Value,
) -> Result<Value> {
    if html.chars().count() > 6 * 1024 * 1024 || !(1..=500).contains(&max_comments) {
        bail!("input outside limits");
    }
    let key = identity(url)?;
    let page = Page::parse(html);
    let mut canonical = page.canonicals.clone();
    if let Some(og_url) = page.meta_str("og:url") {
        canonical.push(og_url.to_owned());
    }
    for other in &canonical {
        let joined = urljoin(url, other).map_err(anyhow::Error::msg)?;
        let other_key = identity(&joined)?;
        if other_key != key {
            bail!("canonical identity mismatch");
        }
    }
    if key[0] == "youtube"
        && let Some(video_id) = page.meta_str("videoId")
        && video_id != key[1]
    {
        bail!("YouTube video ID mismatch");
    }
    let title = page
        .meta_str("og:title")
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let mut doc = json!({
        "platform": key[0],
        "post_id": key[1],
        "title": title,
        "author": Value::Null,
        "published_at": Value::Null,
        "description": "",
        "language": Value::Null,
        "metrics": {},
        "stickers": [],
        "hashtags": [],
        "mentions": [],
        "tracks": [],
        "comments": [],
        "warnings": [],
    });
    let limit = if comments { max_comments } else { 0 };
    let found = match key[0].as_str() {
        "youtube" => youtube::parse_youtube(&page, &mut doc, &key, limit, media)?,
        "tiktok" => parse_tiktok(&page, &mut doc, &key, limit, media)?,
        "instagram" => instagram::parse_instagram(&page, &mut doc, &key, limit, media)?,
        "reddit" => parse_reddit(&page, &mut doc, &key, limit)?,
        _ => unreachable!("identity validates platform"),
    };
    if !found {
        let matched = !canonical.is_empty()
            || (key[0] == "youtube" && page.meta_str("videoId") == Some(key[1].as_str()));
        let og_description = page.meta_str("og:description");
        if !matched || og_description.is_none() || key[0] == "reddit" {
            bail!("no matching public item");
        }
        set_field(
            &mut doc,
            "description",
            Value::String(og_description.unwrap_or("").to_owned()),
        );
        set_field(
            &mut doc,
            "author",
            page.meta_str("author")
                .map(|s| Value::String(s.to_owned()))
                .unwrap_or(Value::Null),
        );
        let published_meta = page
            .meta_str("article:published_time")
            .map(|s| Value::String(s.to_owned()));
        let published = date(published_meta.as_ref());
        set_field(
            &mut doc,
            "published_at",
            published.map(Value::String).unwrap_or(Value::Null),
        );
        if matches!(key[0].as_str(), "instagram" | "youtube") {
            crate::resources::preview(&page.meta_object(), &key[0], &key[1], media);
        }
        push_field(
            &mut doc,
            "warnings",
            Value::String("Open Graph preview only. Description may be incomplete.".to_owned()),
        );
    }
    extract_terms(&mut doc, "hashtags", '#', false);
    extract_terms(&mut doc, "mentions", '@', true);
    Ok(doc)
}

#[test]
fn thai_hashtags_keep_legacy_boundaries() {
    let mut doc = json!({"description":"#เที่ยวญี่ปุ่น #ญี่ปุ่น #camerashop"});
    extract_terms(&mut doc, "hashtags", '#', false);
    assert_eq!(doc["hashtags"], json!(["เท", "ญ", "camerashop"]));
}
