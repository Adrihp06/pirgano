//! Yandex Images engine: one GET to the image search page, reading the HTML-escaped JSON in
//! a `data-state` attribute. The `entities` object is found by structure with depth and size
//! bounds, and items are ordered by their `pos` rank.

use super::{EngineError, MAX_PAGE_BYTES, RawItem, fetch_failure, fetch_page, request_budget};
use reqwest::Client;
use scraper::{Html, Selector};
use serde_json::{Map, Value};
use std::time::Duration;
use tokio::time::Instant as TokioInstant;

pub(crate) const DEFAULT_ENDPOINT: &str = "https://yandex.com/images/search";
const MAX_STATE_BYTES: usize = 1_000_000;
const MAX_JSON_DEPTH: usize = 32;
const MAX_JSON_NODES: usize = 100_000;

pub(super) async fn fetch(
    client: &Client,
    endpoint: &str,
    query: &str,
    deadline: TokioInstant,
    request_timeout: Duration,
) -> Result<Vec<RawItem>, EngineError> {
    let timeout = request_budget(deadline, request_timeout)?;
    let request = client
        .get(endpoint)
        .query(&[("text", query)])
        .header("accept-language", "en-US,en;q=0.9")
        .header(
            "accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .build()
        .map_err(|_| EngineError::Failed("request build failed".into()))?;
    let (status, body) = fetch_page(client, request, timeout, MAX_PAGE_BYTES)
        .await
        .map_err(fetch_failure)?;
    match status {
        403 | 429 | 503 => return Err(EngineError::Blocked(format!("blocked HTTP {status}"))),
        value if (300..400).contains(&value) => {
            return Err(EngineError::Blocked(format!("redirect HTTP {value}")));
        }
        value if !(200..300).contains(&value) => {
            return Err(EngineError::Failed(format!("HTTP {value}")));
        }
        _ => {}
    }
    let page = String::from_utf8_lossy(&body);
    let lower = page.to_ascii_lowercase();
    if lower.contains("showcaptcha") || lower.contains("smartcaptcha") {
        return Err(EngineError::Blocked("Yandex captcha page".into()));
    }
    parse_state(&page).ok_or_else(|| {
        if page.contains("data-state") {
            EngineError::Strike("a results page with no images".into())
        } else {
            EngineError::Blocked("no Yandex data-state in the page".into())
        }
    })
}

fn parse_state(page: &str) -> Option<Vec<RawItem>> {
    let document = Html::parse_document(page);
    let selector = Selector::parse("[data-state]").ok()?;
    for element in document.select(&selector) {
        let Some(state) = element.value().attr("data-state") else {
            continue;
        };
        let Some(value) = parse_state_json(state) else {
            continue;
        };
        let Some(entities) = find_entities(&value) else {
            continue;
        };
        return Some(entities_to_items(entities));
    }
    None
}

fn parse_state_json(state: &str) -> Option<Value> {
    if state.len() > MAX_STATE_BYTES {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(state) {
        return Some(value);
    }
    if state.contains('&') {
        let unescaped = super::bing::html_unescape(state);
        if unescaped.len() <= MAX_STATE_BYTES
            && let Ok(value) = serde_json::from_str::<Value>(&unescaped)
        {
            return Some(value);
        }
    }
    None
}

fn find_entities(value: &Value) -> Option<&Map<String, Value>> {
    fn score(entities: &Map<String, Value>) -> usize {
        entities
            .values()
            .filter(|entity| {
                entity
                    .as_object()
                    .is_some_and(|object| object.get("origUrl").and_then(Value::as_str).is_some())
            })
            .count()
    }

    fn walk<'a>(
        value: &'a Value,
        depth: usize,
        visited: &mut usize,
    ) -> Option<(usize, &'a Map<String, Value>)> {
        if depth > MAX_JSON_DEPTH || *visited >= MAX_JSON_NODES {
            return None;
        }
        *visited += 1;
        let mut best: Option<(usize, &'a Map<String, Value>)> = None;
        if let Value::Object(map) = value {
            if let Some(Value::Object(entities)) = map.get("entities") {
                let items = score(entities);
                if items > 0 {
                    best = Some((items, entities));
                }
            }
            for child in map.values() {
                if let Some(found @ (items, _)) = walk(child, depth + 1, visited)
                    && best.is_none_or(|(best_items, _)| items > best_items)
                {
                    best = Some(found);
                }
            }
        } else if let Value::Array(items) = value {
            for child in items {
                if let Some(found @ (items, _)) = walk(child, depth + 1, visited)
                    && best.is_none_or(|(best_items, _)| items > best_items)
                {
                    best = Some(found);
                }
            }
        }
        best
    }
    walk(value, 0, &mut 0).map(|(_, entities)| entities)
}

fn entities_to_items(entities: &Map<String, Value>) -> Vec<RawItem> {
    let mut ranked = Vec::new();
    for entity in entities.values() {
        let Some(object) = entity.as_object() else {
            continue;
        };
        let Some(image_url) = object.get("origUrl").and_then(Value::as_str) else {
            continue;
        };
        let snippet = object.get("snippet").and_then(Value::as_object);
        let page_url = snippet
            .and_then(|snippet| snippet.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let title = snippet
            .and_then(|snippet| snippet.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let alt = object.get("alt").and_then(Value::as_str).map(str::to_owned);
        let width = object.get("origWidth").and_then(json_u32);
        let height = object.get("origHeight").and_then(json_u32);
        let pos = object.get("pos").map(json_rank).unwrap_or(i64::MAX);
        ranked.push((
            pos,
            RawItem {
                image_url: image_url.to_owned(),
                page_url: page_url.to_owned(),
                title: title.to_owned(),
                alt,
                width,
                height,
            },
        ));
    }
    ranked.sort_by_key(|(pos, _)| *pos);
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn json_u32(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .or_else(|| value.as_i64().and_then(|number| u32::try_from(number).ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|number| *number >= 0.0 && *number <= f64::from(u32::MAX))
                .map(|number| number as u32)
        })
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn json_rank(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
        .or_else(|| value.as_f64().map(|number| number as i64))
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        .unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state_page(value: &Value) -> String {
        let escaped = value
            .to_string()
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!("<html><body><div data-state=\"{escaped}\"></div></body></html>")
    }

    fn entity(pos: i64, url: &str, title: &str) -> Value {
        json!({
            "pos": pos,
            "origUrl": url,
            "origWidth": 1200,
            "origHeight": 800,
            "alt": title,
            "snippet": {"url": "https://example.org/page", "title": title}
        })
    }

    #[test]
    fn finds_entities_at_different_depths_and_orders_by_pos() {
        let shallow = json!({"entities": {
            "b": entity(5, "https://img.example.org/b.jpg", "B"),
            "a": entity(1, "https://img.example.org/a.jpg", "A")
        }});
        let items = parse_state(&state_page(&shallow)).unwrap();
        assert_eq!(items[0].title, "A");
        assert_eq!(items[1].title, "B");

        let deep = json!({
            "aEmpty": {"entities": {}},
            "initialState": {"serpList": {"items": [
                {"other": 1}, {"entities": {
                    "x": entity(20, "https://img.example.org/x.jpg", "X"),
                    "y": entity(3, "https://img.example.org/y.jpg", "Y")
                }}
            ]}}
        });
        let items = parse_state(&state_page(&deep)).unwrap();
        assert_eq!(items[0].title, "Y");
        assert_eq!(items[1].title, "X");
        assert_eq!(items[0].width, Some(1200));
        assert_eq!(items[0].height, Some(800));
    }

    #[test]
    fn rejects_malformed_oversized_and_deep_states() {
        assert!(parse_state("<html><body>nothing</body></html>").is_none());
        let malformed = format!(
            "<html><body><div data-state=\"{}\"></div></body></html>",
            "{&quot;entities&quot;:{"
        );
        assert!(parse_state(&malformed).is_none());
        let oversized = json!({"entities": {"a": entity(0, "https://img.example.org/a.jpg", &"x".repeat(MAX_STATE_BYTES))}});
        assert!(parse_state(&state_page(&oversized)).is_none());
        let mut deep = json!({"entities": {"a": entity(0, "https://img.example.org/a.jpg", "A")}});
        for _ in 0..(MAX_JSON_DEPTH + 2) {
            deep = json!({"next": deep});
        }
        assert!(parse_state(&state_page(&deep)).is_none());
    }
}
