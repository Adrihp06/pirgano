//! Seznam search (`search.seznam.cz`). Class names are build-hashed, so this keys on the stable
//! `data-e-a` / `data-n-id` attributes: organic titles are `a[data-e-a="heading"]`, and the snippet
//! is the first leaf-ish span in the enclosing `[data-n-id]` result block.

use super::{clean_http_url, is_on_domain, squash};
use crate::providers::RawHit;
use reqwest::{Client, RequestBuilder};
use scraper::{ElementRef, Html, Selector};

pub(crate) fn request(client: &Client, query: &str, lang: &str) -> RequestBuilder {
    let builder = client
        .get("https://search.seznam.cz/")
        .query(&[("q", query)]);
    super::browser_headers(builder, lang, true, "none")
}

pub(crate) fn parse(body: &str) -> Vec<RawHit> {
    let doc = Html::parse_document(body);
    let heading_sel = Selector::parse(r#"a[data-e-a="heading"]"#).expect("static selector");
    let span_sel = Selector::parse("span").expect("static selector");

    doc.select(&heading_sel)
        .filter_map(|heading| {
            let url = clean_http_url(heading.value().attr("href")?)?;
            if is_on_domain(&url, "seznam.cz") {
                return None;
            }
            let title = squash(&heading.text().collect::<String>());
            let container = heading
                .ancestors()
                .filter_map(ElementRef::wrap)
                .find(|el| el.value().attr("data-n-id").is_some());
            let snippet = container
                .map(|c| snippet_of(&c, &span_sel))
                .unwrap_or_default();
            Some(RawHit::simple(url, title, snippet, None))
        })
        .collect()
}

/// First span without nested spans, outside links and headings, with enough text to be prose.
fn snippet_of(container: &ElementRef<'_>, span_sel: &Selector) -> String {
    container
        .select(span_sel)
        .filter(|s| s.select(span_sel).next().is_none())
        .filter(|s| {
            !s.ancestors().any(|n| {
                n.value()
                    .as_element()
                    .is_some_and(|e| e.name() == "a" || e.name() == "h3")
            })
        })
        .map(|s| squash(&s.text().collect::<String>()))
        .find(|t| t.chars().count() >= 20)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/web_engines/seznam_alhambra.html");

    #[test]
    fn parses_organic_results_and_excludes_seznam() {
        let hits = parse(FIXTURE);
        assert!(hits.len() >= 8, "got {}", hits.len());
        assert!(hits.iter().all(|h| !is_on_domain(&h.url, "seznam.cz")));
        assert!(hits.iter().all(|h| !h.title.is_empty()));
        assert!(hits.iter().filter(|h| !h.snippet.is_empty()).count() >= 5);
    }
}
