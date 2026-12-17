//! Bing Images engine: one GET to the asynchronous image results page, parsed from the
//! ` m="..."` JSON attributes. No paging and no retries.

use super::{
    EngineError, MAX_ITEM_CHARS, MAX_PAGE_BYTES, RawItem, fetch_failure, fetch_page, request_budget,
};
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant as TokioInstant;

pub(crate) const DEFAULT_ENDPOINT: &str = "https://www.bing.com/images/async";

pub(super) async fn fetch(
    client: &Client,
    endpoint: &str,
    query: &str,
    deadline: TokioInstant,
    request_timeout: Duration,
    market: &str,
) -> Result<Vec<RawItem>, EngineError> {
    let timeout = request_budget(deadline, request_timeout)?;
    let language = market.split_once('-').map_or("en", |(lang, _)| lang);
    let accept_language = if language == "en" {
        format!("{market},{language};q=0.9")
    } else {
        format!("{market},{language};q=0.9,en;q=0.7")
    };
    let request = client
        .get(endpoint)
        .query(&[
            ("q", query),
            ("first", "0"),
            ("count", "35"),
            ("mmasync", "1"),
            ("mkt", market),
            ("setlang", language),
        ])
        .header("accept-language", accept_language)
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
    let attributes = item_attributes(&page);
    if attributes.is_empty() {
        return Err(EngineError::Strike("a results page with no images".into()));
    }
    let mut items = Vec::new();
    for raw in attributes {
        let unescaped = html_unescape(raw);
        let Ok(value) = serde_json::from_str::<Value>(&unescaped) else {
            continue;
        };
        let Some(item) = value.as_object() else {
            continue;
        };
        let Some(image_url) = item.get("murl").and_then(Value::as_str) else {
            continue;
        };
        let page_url = item.get("purl").and_then(Value::as_str).unwrap_or("");
        let title = item.get("t").and_then(Value::as_str).unwrap_or("");
        let alt = item.get("desc").and_then(Value::as_str).map(str::to_owned);
        items.push(RawItem {
            image_url: image_url.to_owned(),
            page_url: page_url.to_owned(),
            title: title.to_owned(),
            alt,
            width: None,
            height: None,
        });
    }
    Ok(items)
}

/// The item pattern is ` m="..."`, one per result.
pub(super) fn item_attributes(page: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let needle = " m=\"";
    let mut rest = page;
    while let Some(index) = rest.find(needle) {
        let after = &rest[index + needle.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let raw = &after[..end];
        if !raw.is_empty() && raw.chars().count() <= MAX_ITEM_CHARS {
            out.push(raw);
        }
        rest = &after[end + 1..];
    }
    out
}

pub(super) fn html_unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut index = 0;
    while let Some(found) = raw[index..].find('&') {
        let start = index + found;
        out.push_str(&raw[index..start]);
        let rest = &raw[start..];
        if let Some(semicolon) = rest.find(';')
            && semicolon > 1
            && semicolon <= 16
            && rest.as_bytes()[1..semicolon].is_ascii()
        {
            let entity = &rest[1..semicolon];
            if let Some(decoded) = decode_entity(entity) {
                out.push(decoded);
                index = start + semicolon + 1;
                continue;
            }
        }
        out.push('&');
        index = start + 1;
    }
    out.push_str(&raw[index..]);
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "quot" | "QUOT" => return Some('"'),
        "amp" | "AMP" => return Some('&'),
        "lt" | "LT" => return Some('<'),
        "gt" | "GT" => return Some('>'),
        "apos" => return Some('\''),
        "nbsp" => return Some('\u{a0}'),
        _ => {}
    }
    let code = if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        entity.strip_prefix('#')?.parse::<u32>().ok()?
    };
    char::from_u32(code)
}
