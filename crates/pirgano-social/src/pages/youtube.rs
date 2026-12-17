use crate::pages::html::Page;
use crate::pages::util::{
    array, date, find_numbers, first_truthy, get, get_opt, integer, integer_digits,
    is_compact_count, json_u64, nullable_string, push_field, py_strip, py_truthy, set_field,
    set_metric, string, strip_group_separators, value_eq_str,
};
use anyhow::{Result, bail};
use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static COMPACT_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\d\s*(?:[kmb]\b|mil\b|million|万|億|千)")
        .case_insensitive(true)
        .build()
        .expect("valid compact count pattern")
});

pub fn yt_text(obj: Option<&Value>) -> String {
    let Some(obj) = obj else {
        return String::new();
    };
    let simple = string(get(obj, &["simpleText"]));
    if !simple.is_empty() {
        return simple.to_owned();
    }
    let mut out = String::new();
    for item in array(get(obj, &["runs"])) {
        out.push_str(string(get(item, &["text"])));
    }
    out
}

pub fn exact_count_str(label: &str) -> Option<u64> {
    let numbers = find_numbers(label);
    if numbers.len() != 1 {
        return None;
    }
    if COMPACT_RE.is_match(label) {
        return None;
    }
    let raw = &numbers[0];
    let raw = if is_compact_count(raw) {
        strip_group_separators(raw)
    } else {
        raw.clone()
    };
    integer_digits(&raw)
}

pub fn exact_count(label: Option<&Value>) -> Option<u64> {
    match label {
        Some(Value::String(text)) => exact_count_str(text),
        _ => None,
    }
}

pub fn likes(primary: Option<&Value>) -> Option<u64> {
    let buttons = array(get_opt(
        primary,
        &["videoActions", "menuRenderer", "topLevelButtons"],
    ));
    for button in buttons {
        let mut like = get(
            button,
            &[
                "segmentedLikeDislikeButtonViewModel",
                "likeButtonViewModel",
                "likeButtonViewModel",
                "toggleButtonViewModel",
                "toggleButtonViewModel",
                "defaultButtonViewModel",
                "buttonViewModel",
            ],
        );
        let mut label = get_opt(like, &["accessibilityText"]);
        if !like.is_some_and(py_truthy) {
            like = get(
                button,
                &[
                    "segmentedLikeDislikeButtonRenderer",
                    "likeButton",
                    "toggleButtonRenderer",
                ],
            );
            label = get_opt(
                like,
                &["defaultText", "accessibility", "accessibilityData", "label"],
            );
        }
        if let Some(n) = exact_count(label) {
            return Some(n);
        }
        let title = get_opt(like, &["title"]);
        let n = if let Some(title) = title.filter(|v| py_truthy(v)) {
            integer(Some(title))
        } else {
            let text = yt_text(get_opt(like, &["defaultText"]));
            integer_digits(&text)
        };
        if let Some(n) = n {
            return Some(n);
        }
    }
    None
}

fn push_field_if_array(doc: &mut Value, field: &str, value: Value) {
    push_field(doc, field, value);
}

pub fn watch_data(initial: &Value, doc: &mut Value, limit: usize) {
    let rows = array(get(
        initial,
        &[
            "contents",
            "twoColumnWatchNextResults",
            "results",
            "results",
            "contents",
        ],
    ));
    let mut sections: Vec<&Value> = Vec::new();
    for row in rows {
        let primary = get(row, &["videoPrimaryInfoRenderer"]);
        if primary.is_some_and(py_truthy)
            && let Some(n) = likes(primary)
        {
            set_metric(doc, "likes", n);
        }
        let detail = get(row, &["videoSecondaryInfoRenderer"]);
        let attributed = string(get_opt(detail, &["attributedDescription", "content"]));
        let body = if !attributed.is_empty() {
            attributed.to_owned()
        } else {
            yt_text(get_opt(detail, &["description"]))
        };
        let description = doc
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if body.starts_with(&description) && body.chars().count() > description.chars().count() {
            set_field(doc, "description", Value::String(body));
        }
        let Some(section) = get(row, &["itemSectionRenderer"]) else {
            continue;
        };
        if !py_truthy(section) {
            continue;
        }
        let header = get(section, &["header", "commentsHeaderRenderer"]);
        let is_comments = header.is_some_and(py_truthy)
            || value_eq_str(get(section, &["sectionIdentifier"]), "comment-item-section")
            || value_eq_str(get(section, &["targetId"]), "comments-section");
        if is_comments {
            sections.push(section);
            let header_value = header.filter(|v| py_truthy(v));
            let count_text = yt_text(get_opt(header_value, &["countText"]));
            if let Some(n) = exact_count_str(&count_text) {
                set_metric(doc, "comments", n);
            }
        }
    }
    if limit == 0 {
        return;
    }
    if initial
        .as_object()
        .is_some_and(|map| map.contains_key("commentThreadRenderer"))
    {
        sections.push(initial);
    }
    for panel in array(get(initial, &["engagementPanels"])) {
        let wrapper = get(panel, &["engagementPanelSectionListRenderer"]);
        if value_eq_str(
            get_opt(wrapper, &["targetId"]),
            "engagement-panel-comments-section",
        ) && let Some(content) = get_opt(wrapper, &["content"])
        {
            sections.push(content);
        }
    }
    let mut entities: HashMap<String, Option<&Value>> = HashMap::new();
    for mutation in array(get(
        initial,
        &["frameworkUpdates", "entityBatchUpdate", "mutations"],
    )) {
        let payload = get(mutation, &["payload", "commentEntityPayload"]);
        let chosen = first_truthy([get_opt(payload, &["key"]), get(mutation, &["entityKey"])]);
        let key = string(chosen);
        if !key.is_empty() {
            entities.insert(key.to_owned(), payload);
        }
    }
    let mut out = Vec::new();
    comments(&sections, &entities, limit, &mut out);
    set_field(doc, "comments", Value::Array(out));
}

fn comments<'a>(
    sections: &[&'a Value],
    entities: &HashMap<String, Option<&'a Value>>,
    limit: usize,
    out: &mut Vec<Value>,
) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<(Option<&'a Value>, Option<String>)> = Vec::new();
    for section in sections.iter().rev() {
        stack.push((Some(*section), None));
    }
    while !stack.is_empty() && out.len() < limit {
        let (obj_opt, parent) = stack.pop().expect("nonempty stack");
        let Some(obj) = obj_opt else { continue };
        if let Value::Array(rows) = obj {
            for row in rows.iter().rev() {
                stack.push((Some(row), parent.clone()));
            }
            continue;
        }
        let Value::Object(map) = obj else { continue };
        if let Some(thread) = map.get("commentThreadRenderer")
            && thread.is_object()
        {
            let root = first_truthy([
                get(thread, &["comment"]),
                get(thread, &["commentViewModel"]),
            ]);
            let root_id = first_truthy([
                get_opt(root, &["commentRenderer", "commentId"]),
                get_opt(root, &["commentViewModel", "commentId"]),
            ]);
            let root_id_text = string(root_id);
            if !root_id_text.is_empty() {
                let replies = get(thread, &["replies"]);
                stack.push((replies, Some(root_id_text.to_owned())));
            }
            stack.push((root, None));
            continue;
        }
        let old = get(obj, &["commentRenderer"]);
        let view = get(obj, &["commentViewModel"]);
        let (cid, text, author): (String, String, String);
        if let Some(old) = old.filter(|v| v.is_object()) {
            cid = string(get(old, &["commentId"])).to_owned();
            text = yt_text(get(old, &["contentText"]));
            author = yt_text(get(old, &["authorText"]));
        } else if let Some(view) = view.filter(|v| v.is_object()) {
            cid = string(get(view, &["commentId"])).to_owned();
            let entity = entities.get(string(get(view, &["commentKey"])));
            let entity_value = entity.copied().flatten();
            if !value_eq_str(get_opt(entity_value, &["properties", "commentId"]), &cid) {
                continue;
            }
            text = string(get_opt(entity_value, &["properties", "content", "content"])).to_owned();
            author = string(get_opt(entity_value, &["author", "displayName"])).to_owned();
        } else {
            for field in [
                "contents",
                "itemSectionRenderer",
                "sectionListRenderer",
                "commentRepliesRenderer",
            ] {
                if let Some(value) = map.get(field)
                    && !matches!(value, Value::Null)
                {
                    stack.push((Some(value), parent.clone()));
                }
            }
            continue;
        }
        if !py_strip(&text).is_empty() && !cid.is_empty() && seen.insert(cid.clone()) {
            let author_value = if author.is_empty() {
                Value::Null
            } else {
                Value::String(author)
            };
            out.push(json!({
                "id": cid,
                "parent_id": parent,
                "text": text,
                "author": author_value,
            }));
        }
    }
}

pub fn embedded_transcript(initial: &Value) -> Option<Value> {
    for panel in array(get(initial, &["engagementPanels"])) {
        let wrapper = get(panel, &["engagementPanelSectionListRenderer"]);
        if !value_eq_str(
            get_opt(wrapper, &["targetId"]),
            "engagement-panel-searchable-transcript",
        ) {
            continue;
        }
        let renderer = get_opt(
            wrapper,
            &[
                "content",
                "transcriptRenderer",
                "content",
                "transcriptSearchPanelRenderer",
            ],
        );
        let segments = array(get_opt(
            renderer,
            &["body", "transcriptSegmentListRenderer", "initialSegments"],
        ));
        if segments.is_empty() || segments.len() > 20000 {
            continue;
        }
        let mut cues = Vec::new();
        for row in segments {
            let Some(segment) = get(row, &["transcriptSegmentRenderer"]) else {
                continue;
            };
            if !segment.is_object() {
                continue;
            }
            let start = integer(get(segment, &["startMs"]));
            let end = integer(get(segment, &["endMs"]));
            let snippet = yt_text(get(segment, &["snippet"]));
            let text = py_strip(&snippet);
            let (Some(start), Some(end)) = (start, end) else {
                continue;
            };
            if !(start < end && end <= 604_800_000) {
                continue;
            }
            if !text.is_empty() {
                cues.push(json!({
                    "text": text,
                    "start_ms": json_u64(start),
                    "end_ms": json_u64(end),
                }));
            }
        }
        if !cues.is_empty() {
            return Some(json!({
                "language": "",
                "kind": "embedded",
                "format": "youtube_panel",
                "cues": cues,
            }));
        }
    }
    None
}

pub fn parse_youtube(
    page: &Page,
    doc: &mut Value,
    key: &[String],
    limit: usize,
    media: &mut Value,
) -> Result<bool> {
    for player in page.objects(Some("ytInitialPlayerResponse")) {
        let Some(item) = get(&player, &["videoDetails"]) else {
            continue;
        };
        if !item.is_object() {
            continue;
        }
        if !value_eq_str(get(item, &["videoId"]), &key[1]) {
            bail!("YouTube item mismatch");
        }
        crate::resources::youtube(&player, &key[1], media);
        let micro = get(&player, &["microformat", "playerMicroformatRenderer"]);
        let author = string(get(item, &["author"])).to_owned();
        let title = string(get(item, &["title"])).to_owned();
        let description = string(get(item, &["shortDescription"])).to_owned();
        let views = integer(get(item, &["viewCount"]));
        let publish_raw = first_truthy([
            get_opt(micro, &["publishDate"]),
            page.meta_value("datePublished"),
        ]);
        let published = date(publish_raw);
        set_field(doc, "author", nullable_string(&author));
        set_field(doc, "title", Value::String(title));
        set_field(doc, "description", Value::String(description));
        let mut metrics = Map::new();
        if let Some(views) = views {
            metrics.insert("views".to_owned(), json_u64(views));
        }
        set_field(doc, "metrics", Value::Object(metrics));
        set_field(
            doc,
            "published_at",
            published.map(Value::String).unwrap_or(Value::Null),
        );
        for obj in array(get(
            &player,
            &[
                "captions",
                "playerCaptionsTracklistRenderer",
                "captionTracks",
            ],
        )) {
            if !obj.is_object() {
                continue;
            }
            let language = string(get(obj, &["languageCode"])).to_owned();
            let kind_raw = string(get(obj, &["kind"]));
            let kind = if kind_raw.is_empty() {
                "provided".to_owned()
            } else {
                kind_raw.to_owned()
            };
            let url = string(get(obj, &["baseUrl"])).to_owned();
            let url_value = if url.is_empty() {
                Value::Null
            } else {
                Value::String(url)
            };
            push_field_if_array(
                doc,
                "tracks",
                json!({
                    "language": language,
                    "kind": kind,
                    "format": "timedtext",
                    "url": url_value,
                }),
            );
        }
        for initial in page.objects(Some("ytInitialData")) {
            if value_eq_str(
                get(
                    &initial,
                    &["currentVideoEndpoint", "watchEndpoint", "videoId"],
                ),
                &key[1],
            ) {
                watch_data(&initial, doc, limit);
                if let Some(track) = embedded_transcript(&initial)
                    && let Some(Value::Array(tracks)) = doc.get_mut("tracks")
                {
                    tracks.insert(0, track);
                }
                break;
            }
        }
        return Ok(true);
    }
    Ok(false)
}
