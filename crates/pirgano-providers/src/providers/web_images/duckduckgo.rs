//! DuckDuckGo Images engine: GET the image search page, read its `vqd` token, then GET the
//! JSON results endpoint. A challenge block is reported as blocked, never solved or retried.

use super::{EngineError, MAX_PAGE_BYTES, RawItem, fetch_failure, fetch_page, request_budget};
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant as TokioInstant;

pub(crate) const DEFAULT_HTML_ENDPOINT: &str = "https://duckduckgo.com/";
pub(crate) const DEFAULT_JSON_ENDPOINT: &str = "https://duckduckgo.com/i.js";
const HEADERS_LANGUAGE: &str = "en-US,en;q=0.9";

pub(super) async fn fetch(
    client: &Client,
    html_endpoint: &str,
    json_endpoint: &str,
    query: &str,
    deadline: TokioInstant,
    request_timeout: Duration,
) -> Result<Vec<RawItem>, EngineError> {
    let timeout = request_budget(deadline, request_timeout)?;
    let request = client
        .get(html_endpoint)
        .query(&[("q", query), ("iax", "images"), ("ia", "images")])
        .header("accept-language", HEADERS_LANGUAGE)
        .header(
            "accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .build()
        .map_err(|_| EngineError::Failed("request build failed".into()))?;
    let (status, body) = fetch_page(client, request, timeout, MAX_PAGE_BYTES)
        .await
        .map_err(fetch_failure)?;
    classify_status(status)?;
    let page = String::from_utf8_lossy(&body);
    let Some(vqd) = extract_vqd(&page) else {
        return Err(EngineError::Blocked(
            "no vqd token in the image search page".into(),
        ));
    };

    let timeout = request_budget(deadline, request_timeout)?;
    let request = client
        .get(json_endpoint)
        .query(&[
            ("l", "us-en"),
            ("o", "json"),
            ("q", query),
            ("vqd", vqd.as_str()),
            ("f", ",,,"),
            ("p", "1"),
        ])
        .header("referer", "https://duckduckgo.com/")
        .header("accept-language", HEADERS_LANGUAGE)
        .header("accept", "application/json, text/plain, */*")
        .build()
        .map_err(|_| EngineError::Failed("request build failed".into()))?;
    let (status, body) = fetch_page(client, request, timeout, MAX_PAGE_BYTES)
        .await
        .map_err(fetch_failure)?;
    if status == 202 {
        if let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(&body)
            && matches!(object.get("challenge"), Some(Value::Object(_)))
        {
            return Err(EngineError::Blocked("DuckDuckGo challenge response".into()));
        }
        return Err(EngineError::Blocked("blocked HTTP 202".into()));
    }
    classify_status(status)?;
    let value: Value = serde_json::from_slice(&body)
        .map_err(|_| EngineError::Failed("invalid DuckDuckGo image results JSON".into()))?;
    let Some(object) = value.as_object() else {
        return Err(EngineError::Failed(
            "invalid DuckDuckGo image results JSON".into(),
        ));
    };
    if matches!(object.get("challenge"), Some(Value::Object(_))) {
        return Err(EngineError::Blocked("DuckDuckGo challenge response".into()));
    }
    let results = object
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| EngineError::Failed("missing results array".into()))?;
    let mut items = Vec::new();
    for result in results {
        let Some(result) = result.as_object() else {
            continue;
        };
        let Some(image) = result.get("image").and_then(Value::as_str) else {
            continue;
        };
        let page_url = result.get("url").and_then(Value::as_str).unwrap_or("");
        let title = result.get("title").and_then(Value::as_str).unwrap_or("");
        let width = result
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        let height = result
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        items.push(RawItem {
            image_url: image.to_owned(),
            page_url: page_url.to_owned(),
            title: title.to_owned(),
            alt: None,
            width,
            height,
        });
    }
    Ok(items)
}

fn classify_status(status: u16) -> Result<(), EngineError> {
    match status {
        202 | 403 | 429 | 503 => Err(EngineError::Blocked(format!("blocked HTTP {status}"))),
        value if (300..400).contains(&value) => {
            Err(EngineError::Blocked(format!("redirect HTTP {value}")))
        }
        value if !(200..300).contains(&value) => Err(EngineError::Failed(format!("HTTP {value}"))),
        _ => Ok(()),
    }
}

pub(super) fn extract_vqd(html: &str) -> Option<String> {
    let mut start = 0;
    while let Some(found) = html[start..].find("vqd") {
        let after_name = start + found + "vqd".len();
        let tail = html[after_name..].trim_start_matches([' ', '\t', '\r', '\n']);
        let Some(rest) = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')) else {
            start = after_name;
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        let token = if let Some(quoted) = rest.strip_prefix('"') {
            quoted.split('"').next()
        } else if let Some(quoted) = rest.strip_prefix('\'') {
            quoted.split('\'').next()
        } else {
            rest.split(|c: char| !is_vqd_char(c)).next()
        };
        if let Some(token) = token
            && (4..=256).contains(&token.len())
            && token.chars().all(is_vqd_char)
        {
            return Some(token.to_owned());
        }
        start = after_name;
    }
    None
}

fn is_vqd_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
}
