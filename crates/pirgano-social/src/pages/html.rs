use crate::pages::util::{is_py_word, py_lstrip, py_strip};
use ego_tree::NodeRef;
use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashMap;

pub struct Script {
    pub id: Option<String>,
    pub type_: Option<String>,
    pub has_data_sjs: bool,
    pub raw: String,
}

pub struct RedditRow {
    pub attrs: HashMap<String, String>,
    pub post: bool,
    pub parent: Option<String>,
    pub chunks: Vec<String>,
}

pub struct Page {
    pub meta: Map<String, Value>,
    pub canonicals: Vec<String>,
    pub scripts: Vec<Script>,
    pub reddit: Vec<RedditRow>,
}

impl Page {
    pub fn parse(html: &str) -> Self {
        let document = Html::parse_document(html);
        let meta_selector = Selector::parse("meta").expect("static selector");
        let link_selector = Selector::parse("link").expect("static selector");
        let script_selector = Selector::parse("script").expect("static selector");
        let reddit_selector =
            Selector::parse("shreddit-post, shreddit-comment").expect("static selector");

        let mut meta = Map::new();
        for element in document.select(&meta_selector) {
            let Some(content) = element.attr("content") else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            for key in ["name", "property", "itemprop"] {
                if let Some(name) = element.attr(key) {
                    meta.insert(name.to_owned(), Value::String(content.to_owned()));
                }
            }
        }

        let mut canonicals = Vec::new();
        for element in document.select(&link_selector) {
            if element.attr("rel") == Some("canonical")
                && let Some(href) = element.attr("href")
                && !href.is_empty()
            {
                canonicals.push(href.to_owned());
            }
        }

        let mut scripts = Vec::new();
        for element in document.select(&script_selector) {
            let raw: String = element.text().collect();
            scripts.push(Script {
                id: element.attr("id").map(str::to_owned),
                type_: element.attr("type").map(str::to_owned),
                has_data_sjs: element.attr("data-sjs").is_some(),
                raw,
            });
        }

        let mut reddit = Vec::new();
        for element in document.select(&reddit_selector) {
            let name = element.value().name();
            let attrs: HashMap<String, String> = element
                .value()
                .attrs()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let parent = reddit_parent(element);
            let chunks = reddit_chunks(element);
            reddit.push(RedditRow {
                attrs,
                post: name == "shreddit-post",
                parent,
                chunks,
            });
        }

        Self {
            meta,
            canonicals,
            scripts,
            reddit,
        }
    }

    pub fn meta_value(&self, key: &str) -> Option<&Value> {
        self.meta.get(key).filter(|v| !matches!(v, Value::Null))
    }

    pub fn meta_str(&self, key: &str) -> Option<&str> {
        self.meta_value(key).and_then(Value::as_str)
    }

    pub fn meta_object(&self) -> Value {
        Value::Object(self.meta.clone())
    }

    pub fn objects(&self, name: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        for script in &self.scripts {
            if let Some(name) = name {
                let Some(raw) = assigned_slice(&script.raw, name) else {
                    continue;
                };
                if let Some(value) = decode_first(raw) {
                    out.push(value);
                }
            } else {
                let id_ok = script.id.as_deref().is_some_and(|id| {
                    matches!(
                        id,
                        "__UNIVERSAL_DATA_FOR_REHYDRATION__" | "SIGI_STATE" | "__NEXT_DATA__"
                    )
                });
                let type_ok = script
                    .type_
                    .as_deref()
                    .is_some_and(|t| matches!(t, "application/json" | "application/ld+json"));
                if !id_ok && !type_ok && !script.has_data_sjs {
                    continue;
                }
                if let Some(value) = decode_first(&script.raw) {
                    out.push(value);
                }
            }
        }
        out
    }
}

fn reddit_parent(row: ElementRef<'_>) -> Option<String> {
    let mut current: NodeRef<'_, Node> = *row;
    while let Some(parent) = current.parent() {
        if let Some(element) = ElementRef::wrap(parent) {
            let name = element.value().name();
            if name == "shreddit-post" || name == "shreddit-comment" {
                return element.attr("thingid").map(str::to_owned);
            }
        }
        current = parent;
    }
    None
}

// Use an explicit stack for untrusted nesting. A child comment owns its
// own text even if it is rendered inside its parent's body.
fn reddit_chunks(root: ElementRef<'_>) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(*root, false)];
    while let Some((node, inside)) = stack.pop() {
        match node.value() {
            Node::Text(text) if inside => {
                let stripped = py_strip(&text.text);
                if !stripped.is_empty() {
                    out.push(stripped.to_owned());
                }
            }
            Node::Element(el) => {
                if node.id() != root.id()
                    && matches!(el.name(), "script" | "shreddit-post" | "shreddit-comment")
                {
                    continue;
                }
                let body = inside || matches!(el.attr("slot"), Some("comment" | "text-body"));
                stack.extend(node.children().rev().map(|child| (child, body)));
            }
            _ => {}
        }
    }
    out
}

#[test]
fn nested_reddit_comments_keep_their_own_text() {
    let page = Page::parse(&format!(
        "<shreddit-post thingid='one'><div slot='text-body'>a{}b<shreddit-comment slot='comment'>reply</shreddit-comment>{}c</div></shreddit-post>",
        "<div>".repeat(512),
        "</div>".repeat(512)
    ));
    assert_eq!(page.reddit[0].chunks, ["a", "b", "c"]);
    assert_eq!(page.reddit[1].chunks, ["reply"]);
    assert_eq!(page.reddit[1].parent.as_deref(), Some("one"));
}

fn assigned_slice<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let mut offset = 0usize;
    while offset <= raw.len() {
        let pos = raw[offset..].find(name)?;
        let start = offset + pos;
        let prev = raw[..start].chars().next_back();
        if prev.is_some_and(|c| is_py_word(c) || c == '$') {
            offset = start + name.len();
            continue;
        }
        let mut idx = start + name.len();
        let rest = &raw[idx..];
        let mut quote_len = 0usize;
        for b in rest.bytes() {
            if matches!(b, b'"' | b'\'' | b']') {
                quote_len += 1;
            } else {
                break;
            }
        }
        idx += quote_len;
        let after_quotes = &raw[idx..];
        let trimmed = py_lstrip(after_quotes);
        if trimmed.starts_with('=') {
            let eq_ws = after_quotes.len() - trimmed.len();
            let value_start = idx + eq_ws + 1;
            let value_rest = &raw[value_start..];
            let after_ws = py_lstrip(value_rest);
            let ws = value_rest.len() - after_ws.len();
            return Some(&raw[value_start + ws..]);
        }
        offset = start + name.len();
    }
    None
}

fn decode_first(raw: &str) -> Option<Value> {
    let trimmed = py_lstrip(raw);
    if trimmed.is_empty() {
        return None;
    }
    let mut deserializer = serde_json::Deserializer::from_str(trimmed);
    let value = Value::deserialize(&mut deserializer).ok()?;
    if value.is_object() { Some(value) } else { None }
}
