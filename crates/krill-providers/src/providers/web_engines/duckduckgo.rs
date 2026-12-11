//! DuckDuckGo HTML endpoint (`html.duckduckgo.com/html/`, POST form). Results link through
//! `duckduckgo.com/l/?uddg=<target>` redirects, which are decoded here. Ads are skipped.

use super::{browser_headers, clean_http_url, is_on_domain, squash};
use crate::providers::RawHit;
use reqwest::{Client, RequestBuilder};
use scraper::{ElementRef, Html, Selector};
use url::Url;

pub(crate) fn request(client: &Client, query: &str, lang: &str) -> RequestBuilder {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("q", query)
        .append_pair("kl", region(lang))
        .finish();
    let builder = client
        .post("https://html.duckduckgo.com/html/")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Origin", "https://html.duckduckgo.com")
        .header("Referer", "https://html.duckduckgo.com/")
        .body(body);
    browser_headers(builder, lang, true, "same-origin")
}

/// DuckDuckGo region code (`kl`) for a language; `wt-wt` means no region preference.
fn region(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "es" => "es-es",
        "en" => "us-en",
        "fr" => "fr-fr",
        "de" => "de-de",
        "it" => "it-it",
        "pt" => "pt-pt",
        "ja" => "jp-jp",
        _ => "wt-wt",
    }
}

pub(crate) fn parse(body: &str) -> Vec<RawHit> {
    let doc = Html::parse_document(body);
    let block_sel = Selector::parse("div.result").expect("static selector");
    let link_sel = Selector::parse("a.result__a").expect("static selector");
    let snippet_sel = Selector::parse(".result__snippet").expect("static selector");

    doc.select(&block_sel)
        .filter(|block| !is_ad(block))
        .filter_map(|block| {
            let link = block.select(&link_sel).next()?;
            let url = resolve_redirect(link.value().attr("href")?)?;
            let title = squash(&link.text().collect::<String>());
            let snippet = block
                .select(&snippet_sel)
                .next()
                .map(|s| squash(&s.text().collect::<String>()))
                .unwrap_or_default();
            Some(RawHit::simple(url, title, snippet, None))
        })
        .collect()
}

fn is_ad(block: &ElementRef<'_>) -> bool {
    block
        .value()
        .attr("class")
        .unwrap_or("")
        .split_whitespace()
        .any(|c| c == "result--ad")
}

/// `//duckduckgo.com/l/?uddg=<encoded>` -> decoded target. Other DuckDuckGo links (ads, internal
/// navigation) are dropped.
fn resolve_redirect(href: &str) -> Option<String> {
    let full = if href.starts_with("//") {
        format!("https:{href}")
    } else if href.starts_with('/') {
        format!("https://duckduckgo.com{href}")
    } else {
        href.to_string()
    };
    if is_on_domain(&full, "duckduckgo.com") {
        let url = Url::parse(&full).ok()?;
        if url.path() != "/l/" {
            return None;
        }
        let (_, target) = url.query_pairs().find(|(k, _)| k == "uddg")?;
        return clean_http_url(&target);
    }
    clean_http_url(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str =
        include_str!("../../../tests/fixtures/web_engines/duckduckgo_alhambra.html");

    #[test]
    fn decodes_uddg_redirects() {
        assert_eq!(
            resolve_redirect(
                "//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1&rut=x"
            )
            .as_deref(),
            Some("https://example.org/a?b=1")
        );
        assert_eq!(resolve_redirect("//duckduckgo.com/y.js?ad_domain=x"), None);
        assert_eq!(
            resolve_redirect("https://example.org/plain").as_deref(),
            Some("https://example.org/plain")
        );
    }

    #[test]
    fn parses_fixture_skipping_ads() {
        let hits = parse(FIXTURE);
        assert!(hits.len() >= 8, "got {}", hits.len());
        assert!(hits.iter().all(|h| h.url.starts_with("http")));
        assert!(hits.iter().all(|h| !h.url.contains("duckduckgo.com")));
        assert!(hits.iter().all(|h| !h.snippet.is_empty()));
    }
}
