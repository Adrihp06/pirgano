//! Mwmbl JSON API (`api.mwmbl.org/api/v1/search/?s=...`). `title` and `extract` are arrays of
//! `{value, is_bold}` segments that are concatenated back into plain text.

use super::{clean_http_url, dedupe, squash};
use crate::providers::RawHit;
use reqwest::{Client, RequestBuilder};
use serde::Deserialize;

pub(crate) fn request(client: &Client, query: &str, lang: &str) -> RequestBuilder {
    // An open API: Pirgano's own User-Agent (the shared client's), no browser disguise.
    let _ = lang;
    client
        .get("https://api.mwmbl.org/api/v1/search/")
        .query(&[("s", query)])
        .header("Accept", "application/json")
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: Vec<Segment>,
    #[serde(default)]
    extract: Vec<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    #[serde(default)]
    value: String,
}

fn join(segments: &[Segment]) -> String {
    squash(
        &segments
            .iter()
            .map(|s| s.value.as_str())
            .collect::<String>(),
    )
}

pub(crate) fn parse(body: &str) -> Vec<RawHit> {
    let Ok(items) = serde_json::from_str::<Vec<Item>>(body) else {
        return Vec::new();
    };
    let hits = items
        .into_iter()
        .filter_map(|item| {
            let url = clean_http_url(&item.url)?;
            Some(RawHit::simple(
                url,
                join(&item.title),
                join(&item.extract),
                None,
            ))
        })
        .collect();
    dedupe(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str =
        include_str!("../../../tests/fixtures/web_engines/mwmbl_rust_async_trait.json");

    #[test]
    fn concatenates_segments() {
        let hits = parse(FIXTURE);
        assert!(!hits.is_empty());
        assert!(hits[0].title.contains("async trait") || hits[0].title.contains("async"));
        assert!(hits.iter().all(|h| h.url.starts_with("http")));
        assert!(!hits[0].snippet.contains("  "));
    }

    #[test]
    fn invalid_json_yields_nothing() {
        assert!(parse("<html>not json</html>").is_empty());
    }
}
