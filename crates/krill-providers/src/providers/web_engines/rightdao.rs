//! RightDAO search (`rightdao.com/search?q=...`), an independent HTML index. Each result is a
//! `div.item` with `div.title > a` (link), `div.ellipsis-lg` (title) and `div.description`
//! (snippet, minus the leading date span).

use super::{clean_http_url, is_on_domain, squash};
use crate::providers::RawHit;
use reqwest::{Client, RequestBuilder};
use scraper::{Html, Selector};

pub(crate) fn request(client: &Client, query: &str, lang: &str) -> RequestBuilder {
    let builder = client
        .get("https://rightdao.com/search")
        .query(&[("q", query)]);
    super::browser_headers(builder, lang, true, "none")
}

pub(crate) fn parse(body: &str) -> Vec<RawHit> {
    let doc = Html::parse_document(body);
    let item_sel = Selector::parse("div.item").expect("static selector");
    let link_sel = Selector::parse("div.title a").expect("static selector");
    let title_sel = Selector::parse("div.ellipsis-lg").expect("static selector");
    let desc_sel = Selector::parse("div.description").expect("static selector");

    doc.select(&item_sel)
        .filter_map(|item| {
            let link = item.select(&link_sel).next()?;
            let url = clean_http_url(link.value().attr("href")?)?;
            if is_on_domain(&url, "rightdao.com") {
                return None;
            }
            let title_el = item.select(&title_sel).next().unwrap_or(link);
            let mut title = squash(&title_el.text().collect::<String>());
            if title.is_empty() {
                // Some index entries have an empty title block; the URL is the next best label.
                title = url.clone();
            }
            // Drop the date span; keep the rest of the description text.
            let snippet = item
                .select(&desc_sel)
                .next()
                .map(|d| {
                    d.children()
                        .filter(|n| {
                            n.value()
                                .as_element()
                                .is_none_or(|e| e.name() != "span")
                        })
                        .filter_map(|n| n.value().as_text().map(|t| t.to_string()))
                        .collect::<String>()
                })
                .map(|s| squash(&s))
                .unwrap_or_default();
            Some(RawHit::simple(url, title, snippet, None))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/web_engines/rightdao_rust_async_trait.html");

    #[test]
    fn parses_items() {
        let hits = parse(FIXTURE);
        assert!(hits.len() >= 8, "got {}", hits.len());
        assert!(hits.iter().all(|h| !h.url.contains("rightdao.com")));
        assert!(hits.iter().all(|h| !h.title.is_empty()));
    }
}
