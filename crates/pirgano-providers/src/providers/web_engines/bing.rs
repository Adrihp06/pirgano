//! Bing web results (`www.bing.com/search`). Organic results are `li.b_algo`; outbound links
//! may be click-tracking redirects (`bing.com/ck/a?...&u=a1<base64url>`), decoded here.

use super::{base64url_decode, browser_headers, clean_http_url, is_on_domain, squash};
use crate::providers::RawHit;
use reqwest::{Client, RequestBuilder};
use scraper::{ElementRef, Html, Selector};
use url::Url;

pub(crate) fn request(client: &Client, query: &str, lang: &str) -> RequestBuilder {
    let setlang = lang.trim().to_ascii_lowercase();
    let setlang = if setlang.is_empty() {
        "en".to_string()
    } else {
        setlang
    };
    let builder = client
        .get("https://www.bing.com/search")
        .query(&[("q", query), ("setlang", setlang.as_str())]);
    browser_headers(builder, lang, true, "none")
}

pub(crate) fn parse(body: &str) -> Vec<RawHit> {
    let doc = Html::parse_document(body);
    let block_sel = Selector::parse("li.b_algo").expect("static selector");
    let link_sel = Selector::parse("h2 a").expect("static selector");
    let snippet_sel = Selector::parse(".b_caption p").expect("static selector");

    doc.select(&block_sel)
        .filter_map(|block| {
            let link = block.select(&link_sel).next()?;
            let url = resolve_link(link.value().attr("href")?)?;
            let title = squash(&link.text().collect::<String>());
            let snippet = snippet_text(&block, &snippet_sel);
            Some(RawHit::simple(url, title, snippet, None))
        })
        .collect()
}

fn snippet_text(block: &ElementRef<'_>, sel: &Selector) -> String {
    block
        .select(sel)
        .next()
        .map(|p| squash(&p.text().collect::<String>()))
        .unwrap_or_default()
}

/// Bing tracking redirect -> decoded target; other bing.com links are dropped.
fn resolve_link(href: &str) -> Option<String> {
    let full = if href.starts_with('/') {
        format!("https://www.bing.com{href}")
    } else {
        href.to_string()
    };
    if !is_on_domain(&full, "bing.com") {
        return clean_http_url(&full);
    }
    let url = Url::parse(&full).ok()?;
    if !url.path().starts_with("/ck/a") {
        return None;
    }
    let (_, u) = url.query_pairs().find(|(k, _)| k == "u")?;
    let encoded = u.strip_prefix("a1")?;
    let decoded = String::from_utf8(base64url_decode(encoded)?).ok()?;
    clean_http_url(&decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str =
        include_str!("../../../tests/fixtures/web_engines/bing_rust_async_trait.html");

    #[test]
    fn decodes_ck_redirect() {
        // "https://example.org/x?y=1" in base64url, prefixed with "a1".
        let target = "aHR0cHM6Ly9leGFtcGxlLm9yZy94P3k9MQ";
        let href = format!("https://www.bing.com/ck/a?!&&p=abc&ptn=3&u=a1{target}&ntb=1");
        assert_eq!(
            resolve_link(&href).as_deref(),
            Some("https://example.org/x?y=1")
        );
        assert_eq!(resolve_link("https://www.bing.com/search?q=x"), None);
        assert_eq!(
            resolve_link("https://example.org/direct").as_deref(),
            Some("https://example.org/direct")
        );
    }

    #[test]
    fn parses_fixture() {
        let hits = parse(FIXTURE);
        assert!(hits.len() >= 8, "got {}", hits.len());
        assert!(
            hits.iter()
                .all(|h| h.url.starts_with("http") && !h.url.contains("bing.com"))
        );
        assert!(hits.iter().any(|h| !h.snippet.is_empty()));
    }
}
