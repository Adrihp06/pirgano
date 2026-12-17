use crate::pages::html::Page;
use crate::pages::util::{
    array, date, first_truthy, get, integer, nullable_string, py_truthy, replace_metrics,
    set_field, string, value_eq_str,
};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::borrow::Cow;

pub fn private(post: &Value) -> bool {
    let paths: [&[&str]; 4] = [
        &["is_private"],
        &["user", "is_private"],
        &["owner", "is_private"],
        &["is_gated"],
    ];
    for path in paths {
        if get(post, path).is_some_and(py_truthy) {
            return true;
        }
    }
    false
}

struct RelayData<'a> {
    pending: Vec<(&'a Value, bool, usize)>,
    visited: usize,
    resume: Option<(&'a Value, bool, usize)>,
}

impl<'a> RelayData<'a> {
    fn new(obj: &'a Value) -> Self {
        Self {
            pending: vec![(obj, false, 0)],
            visited: 0,
            resume: None,
        }
    }
}

impl<'a> Iterator for RelayData<'a> {
    type Item = Result<&'a Value>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((node, relay, depth)) = self.resume.take()
                && let Value::Object(map) = node
            {
                for key in ["require", "__bbox"] {
                    if let Some(value) = map.get(key) {
                        self.pending.push((value, relay, depth + 1));
                    }
                }
            }
            let (node, relay, depth) = self.pending.pop()?;
            self.visited += 1;
            if self.visited > 50_000 || depth > 24 {
                return Some(Err(anyhow!("Instagram prefetch exceeds structural limits")));
            }
            match node {
                Value::Object(map) => {
                    if relay
                        && let Some(data) = get(node, &["result", "data"])
                        && data.is_object()
                    {
                        self.resume = Some((node, relay, depth));
                        return Some(Ok(data));
                    }
                    for key in ["require", "__bbox"] {
                        if let Some(value) = map.get(key) {
                            self.pending.push((value, relay, depth + 1));
                        }
                    }
                }
                Value::Array(rows) => {
                    let relay = relay
                        || rows.first().is_some_and(
                            |v| matches!(v, Value::String(s) if s == "RelayPrefetchedStreamCache"),
                        );
                    for child in rows.iter().rev() {
                        if child.is_object() || child.is_array() {
                            if self.pending.len() > 50_000 {
                                return Some(Err(anyhow!(
                                    "Instagram prefetch exceeds structural limits"
                                )));
                            }
                            self.pending.push((child, relay, depth + 1));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn visit_polaris<'a, F>(data: &'a Value, callback: &mut F) -> Result<()>
where
    F: FnMut(Option<Cow<'a, Value>>, Option<&'a Value>) -> Result<()>,
{
    let wrapper = data
        .as_object()
        .and_then(|map| map.get("xig_polaris_media"))
        .unwrap_or(&Value::Null);
    let Some(post) = get(wrapper, &["if_not_gated_logged_out"]) else {
        return callback(None, None);
    };
    if !post.is_object() {
        return callback(None, None);
    }
    if private(wrapper) {
        bail!("Instagram post is restricted");
    }
    let forced =
        wrapper.as_object().and_then(|map| map.get("can_download")) == Some(&Value::Bool(false));
    let post_cow = if forced {
        let mut copy = post.clone();
        if let Value::Object(map) = &mut copy {
            map.insert("can_download".to_owned(), Value::Bool(false));
        }
        Cow::Owned(copy)
    } else {
        Cow::Borrowed(post)
    };
    let comments = get(wrapper, &["comments_connection", "edges"]);
    callback(Some(post_cow), comments)
}

fn visit_candidates<'a, F>(obj: &'a Value, mut callback: F) -> Result<()>
where
    F: FnMut(Option<Cow<'a, Value>>, Option<&'a Value>) -> Result<()>,
{
    for post in [
        get(obj, &["graphql", "shortcode_media"]),
        get(obj, &["data", "xdt_shortcode_media"]),
    ] {
        if let Some(post) = post
            && post.is_object()
        {
            callback(Some(Cow::Borrowed(post)), None)?;
        }
    }
    for post in array(get(obj, &["items"])) {
        if post.is_object() {
            callback(Some(Cow::Borrowed(post)), None)?;
        }
    }
    let nested = get(obj, &["data"]);
    for data in [Some(obj), nested] {
        if let Some(data) = data
            && data.is_object()
            && data
                .as_object()
                .is_some_and(|map| map.contains_key("xig_polaris_media"))
        {
            visit_polaris(data, &mut callback)?;
        }
    }
    let relay = RelayData::new(obj);
    for next in relay {
        let data = next?;
        if data
            .as_object()
            .is_some_and(|map| map.contains_key("xig_polaris_media"))
        {
            visit_polaris(data, &mut callback)?;
        } else if let Some(post) = get(data, &["xdt_shortcode_media"])
            && post.is_object()
        {
            callback(Some(Cow::Borrowed(post)), None)?;
        }
    }
    Ok(())
}

pub fn find_post<'a>(
    objects: &'a [Value],
    code: &str,
) -> Result<(Option<Cow<'a, Value>>, Option<&'a Value>)> {
    let mut mismatch = false;
    let mut gated = false;
    let mut selected: Option<(Cow<'a, Value>, Option<&'a Value>)> = None;
    for obj in objects {
        visit_candidates(obj, |post, comments| {
            let Some(post) = post else {
                gated = true;
                return Ok(());
            };
            let Some(map) = post.as_object() else {
                mismatch = true;
                return Ok(());
            };
            let mut ids = Vec::new();
            for key in ["shortcode", "code"] {
                if let Some(value) = map.get(key) {
                    ids.push(value);
                }
            }
            if ids.is_empty() || ids.iter().any(|value| !value_eq_str(Some(value), code)) {
                mismatch = true;
                return Ok(());
            }
            if private(&post) {
                bail!("Instagram post is restricted");
            }
            let can_download_false = map.get("can_download") == Some(&Value::Bool(false));
            if selected.is_none() || can_download_false {
                selected = Some((post, comments));
            }
            Ok(())
        })?;
    }
    if gated {
        bail!("Instagram did not expose a public item");
    }
    if let Some((post, comments)) = selected {
        return Ok((Some(post), comments));
    }
    if mismatch {
        bail!("Instagram shortcode mismatch");
    }
    Ok((None, None))
}

fn first_present<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let map = obj.as_object()?;
    for key in keys {
        if let Some(value) = map.get(*key) {
            return Some(value);
        }
    }
    None
}

pub fn parse_instagram(
    page: &Page,
    doc: &mut Value,
    key: &[String],
    limit: usize,
    media: &mut Value,
) -> Result<bool> {
    let objects = page.objects(None);
    let (item, comments) = find_post(&objects, &key[1])?;
    let Some(item) = item else {
        return Ok(false);
    };
    let mut warnings = doc
        .get("warnings")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    crate::resources::instagram(&item, &key[1], media, &mut warnings);
    set_field(doc, "warnings", warnings);

    let edges = array(get(&item, &["edge_media_to_caption", "edges"]));
    let author = string(first_truthy([
        get(&item, &["owner", "username"]),
        get(&item, &["user", "username"]),
    ]));
    let description = if !edges.is_empty() {
        string(get(&edges[0], &["node", "text"])).to_owned()
    } else {
        string(get(&item, &["caption", "text"])).to_owned()
    };
    let taken = if item
        .as_object()
        .is_some_and(|map| map.contains_key("taken_at_timestamp"))
    {
        item.as_object()
            .and_then(|map| map.get("taken_at_timestamp"))
    } else {
        item.as_object().and_then(|map| map.get("taken_at"))
    };
    let published = date(taken);
    let views = integer(first_present(
        &item,
        &["video_view_count", "view_count", "play_count"],
    ));
    let likes = integer(
        if item
            .as_object()
            .is_some_and(|map| map.contains_key("like_count"))
        {
            item.as_object().and_then(|map| map.get("like_count"))
        } else {
            get(&item, &["edge_media_preview_like", "count"])
        },
    );
    let comment_count = integer(
        if item
            .as_object()
            .is_some_and(|map| map.contains_key("comment_count"))
        {
            item.as_object().and_then(|map| map.get("comment_count"))
        } else {
            get(&item, &["edge_media_to_parent_comment", "count"])
        },
    );
    set_field(doc, "author", nullable_string(author));
    set_field(doc, "description", Value::String(description));
    set_field(
        doc,
        "published_at",
        published.map(Value::String).unwrap_or(Value::Null),
    );
    let mut rows = Vec::new();
    if let Some(views) = views {
        rows.push(("views", views));
    }
    if let Some(likes) = likes {
        rows.push(("likes", likes));
    }
    if let Some(comment_count) = comment_count {
        rows.push(("comments", comment_count));
    }
    replace_metrics(doc, rows);

    let comment_rows = first_truthy([
        comments,
        get(&item, &["edge_media_to_parent_comment", "edges"]),
        get(&item, &["preview_comments"]),
    ]);
    let comments_value =
        crate::pages::embedded_comments(comment_rows.unwrap_or(&Value::Null), &key[1], limit);
    set_field(doc, "comments", comments_value);
    Ok(true)
}
