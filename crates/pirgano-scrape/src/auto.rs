//! Recipe-free, deterministic scraping: main listing, tables, document links and JSON-LD.
//!
//! Heuristics only, no JavaScript. Every page goes through `Fetcher::scrape_body`;
//! document links are reported but never downloaded.
use anyhow::{Result, ensure};
use pirgano_fetch::Fetcher;
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use url::Url;

const MAX_BYTES: usize = 8_000_000;
const TEXT_CHARS: usize = 2000;
const PDF_CHARS: usize = 20000;
const DOCUMENTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "csv", "epub",
    "zip",
];
/// Selectors that can also be replayed by a recipe.
const NEXT: &[&str] = &[
    r#"link[rel~="next"]"#,
    r#"a[rel~="next"]"#,
    r#"a[aria-label^="next" i]"#,
    r#"a[aria-label^="siguiente" i]"#,
    r#"a[title^="next" i]"#,
    r#"a[title^="siguiente" i]"#,
    "li.next > a",
    "a.next",
];
/// Anchor texts, most specific first: a lone » often means "last page".
const NEXT_TEXT: &[&str] = &[
    "next",
    "next page",
    "next »",
    "next ›",
    "next →",
    "siguiente",
    "siguiente »",
    "siguiente ›",
    "siguiente →",
    "página siguiente",
    "›",
    "→",
    "»",
];
const HEADING_LINK: &str = "h1 a[href], h2 a[href], h3 a[href], h4 a[href], h5 a[href], h6 a[href]";

/// Scrape up to `pages` (1..=20) same-origin pages; `limit` (1..=200) caps each collection.
pub async fn run(fetcher: &Fetcher, url: &str, pages: usize, limit: usize) -> Result<Value> {
    crawl(url, pages, limit, move |u| async move {
        Ok::<_, anyhow::Error>(fetcher.scrape_body(&u).await?)
    })
    .await
}

#[derive(Default)]
struct Collection {
    values: Vec<Value>,
    seen: HashSet<String>,
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    truncated: bool,
}

impl Budget {
    fn fits(&mut self, value: &Value) -> bool {
        let size = value.to_string().len();
        let ok = self.bytes + size <= MAX_BYTES;
        if ok {
            self.bytes += size;
        } else {
            self.truncated = true;
        }
        ok
    }

    fn push(&mut self, to: &mut Collection, key: Option<String>, value: Value, limit: usize) {
        if key.as_ref().is_some_and(|k| to.seen.contains(k)) {
            return;
        }
        if to.values.len() >= limit {
            self.truncated = true;
        } else if self.fits(&value) {
            to.seen.extend(key);
            to.values.push(value);
        }
    }
}

struct Table {
    caption: String,
    headers: Vec<String>,
    rows: Vec<Value>,
}

struct Listing {
    selector: String,
    /// Selector of the primary link inside an item; `None` when the item is the link.
    link: Option<&'static str>,
    /// The selector alone reproduces the items, without menu exclusions.
    exact: bool,
}

#[derive(Default)]
struct Page {
    items: Vec<Value>,
    tables: Vec<Table>,
    documents: Vec<(String, Value)>,
    jsonld: Vec<Value>,
    next: Option<String>,
    /// Set when `next` can be expressed as CSS.
    next_selector: Option<&'static str>,
    base_override: bool,
}

async fn crawl<F, Fut>(url: &str, pages: usize, limit: usize, mut fetch: F) -> Result<Value>
where
    F: FnMut(Url) -> Fut,
    Fut: Future<Output = Result<(Url, Vec<u8>)>>,
{
    ensure!(
        (1..=20).contains(&pages) && (1..=200).contains(&limit),
        "pages must be 1..=20 and limit must be 1..=200"
    );
    let start = crate::link(&Url::parse(url)?, url)?;
    let mut current = start.clone();
    let mut seen = HashSet::new();
    let mut budget = Budget::default();
    let mut items = Collection::default();
    let mut documents = Collection::default();
    let mut jsonld = Collection::default();
    let mut tables = Vec::new();
    let mut table_rows = 0;
    let mut warnings = Vec::<String>::new();
    let mut listing: Option<Listing> = None;
    let mut next_selector = None;
    let mut base_override = false;
    let mut pdf_text = None;
    let mut count = 0;

    for _ in 0..pages {
        if !seen.insert(current.clone()) {
            warnings.push("pagination loop".into());
            break;
        }
        let (base, bytes) = match fetch(current.clone()).await {
            Ok(response) => response,
            // Keep what earlier pages returned.
            Err(e) if count > 0 => {
                warnings.push(format!("stopped at {current}: {e}"));
                budget.truncated = true;
                break;
            }
            Err(e) => return Err(e),
        };
        ensure!(base.origin() == start.origin(), "cross-origin page refused");
        if base != current && !seen.insert(base.clone()) {
            warnings.push("redirect loop in pagination".into());
            break;
        }
        count += 1;

        if bytes.starts_with(b"%PDF-") {
            if count > 1 {
                warnings.push(format!("pagination led to a PDF: {base}"));
                budget.push(
                    &mut documents,
                    Some(base.to_string()),
                    json!({"url": base.as_str(), "text": "", "_source": current.as_str()}),
                    limit,
                );
                break;
            }
            let source = base.to_string();
            let text = pirgano_fetch::pdf::blocking(None, move || {
                pirgano_fetch::extract::extract_pdf_text(&bytes)
            });
            match text.await {
                Err(failure) => warnings.push(failure.to_string()),
                Ok(text) if text.trim().is_empty() => warnings
                    .push("no readable PDF text (scan, encrypted or invalid document)".into()),
                Ok(text) => {
                    budget.truncated |= text.chars().nth(PDF_CHARS).is_some();
                    pdf_text = Some(text.chars().take(PDF_CHARS).collect::<String>());
                }
            }
            budget.push(
                &mut documents,
                Some(source.clone()),
                json!({"url": source, "text": "", "_source": source}),
                limit,
            );
            break;
        }

        let html = String::from_utf8_lossy(&bytes);
        if matches!(html, std::borrow::Cow::Owned(_)) {
            warnings.push(format!("non UTF-8 bytes replaced at {base}"));
        }
        if count == 1 {
            listing = detect(&pirgano_fetch::extract::visible_dom(&html), &base);
        }
        let page = parse(&html, &base, listing.as_ref(), &mut budget);
        base_override |= page.base_override;
        if listing.is_some() && page.items.is_empty() {
            warnings.push(format!("listing selector matched nothing at {base}"));
        }
        for item in page.items {
            budget.push(&mut items, None, item, limit);
        }
        for table in page.tables {
            let take = table.rows.len().min(limit - table_rows);
            budget.truncated |= take < table.rows.len();
            let mut rows = Vec::new();
            for row in table.rows.into_iter().take(take) {
                if budget.fits(&row) {
                    rows.push(row);
                }
            }
            if !rows.is_empty() {
                table_rows += rows.len();
                tables.push(json!({
                    "_source": base.as_str(),
                    "caption": table.caption,
                    "headers": table.headers,
                    "rows": rows,
                }));
            }
        }
        for (key, document) in page.documents {
            budget.push(&mut documents, Some(key), document, limit);
        }
        for object in page.jsonld {
            budget.push(&mut jsonld, Some(object.to_string()), object, limit);
        }

        let Some(next) = page.next else { break };
        if count == 1 {
            next_selector = page.next_selector;
            if next_selector.is_none() && pages > 1 {
                warnings.push("next link found by text only; not exported in the recipe".into());
            }
        }
        let full = if listing.is_some() {
            items.values.len() >= limit
        } else if table_rows > 0 {
            table_rows >= limit
        } else {
            documents.values.len() >= limit
        };
        if count == pages || full {
            budget.truncated = true;
            break;
        }
        match crate::local(&base, &next) {
            Ok(url) => current = url,
            Err(e) => {
                warnings.push(format!("next page not followed: {e}"));
                break;
            }
        }
    }

    let recipe = recipe(listing.as_ref(), next_selector, base_override);
    let recipe_toml = recipe.as_ref().map(toml);
    if recipe.is_none() && listing.is_some() {
        warnings.push("listing found, but it cannot be exported as a recipe".into());
    }
    if items.values.is_empty()
        && tables.is_empty()
        && documents.values.is_empty()
        && jsonld.values.is_empty()
    {
        warnings.push("no structured content found (the page may need JavaScript)".into());
    }
    let mut out = json!({
        "url": start.as_str(),
        "pages": count,
        "items": items.values,
        "tables": tables,
        "documents": documents.values,
        "jsonld": jsonld.values,
        "recipe": recipe,
        "recipe_toml": recipe_toml,
        "warnings": warnings,
        "truncated": budget.truncated,
    });
    if let Some(text) = pdf_text {
        out["pdf_text"] = text.into();
    }
    Ok(out)
}

/// A recipe in the shape of [`crate::Recipe`].
fn recipe(listing: Option<&Listing>, next: Option<&str>, base_override: bool) -> Option<Value> {
    let listing = listing.filter(|l| l.exact && !base_override && l.selector.len() <= 512)?;
    let link = listing.link?;
    let mut recipe = json!({
        "item": listing.selector,
        "fields": {"title": link, "url": format!("{link}@href")},
    });
    if let Some(next) = next {
        recipe["next"] = next.into();
    }
    Some(recipe)
}

/// JSON string escapes are valid in TOML basic strings.
fn toml(recipe: &Value) -> String {
    let mut out = format!("item = {}\n", recipe["item"]);
    if let Some(next) = recipe.get("next") {
        out.push_str(&format!("next = {next}\n"));
    }
    out.push_str("\n[fields]\n");
    for (key, value) in recipe["fields"].as_object().into_iter().flatten() {
        out.push_str(&format!("{key} = {value}\n"));
    }
    out
}

fn select<'a>(doc: &'a Html, css: &str) -> Vec<ElementRef<'a>> {
    Selector::parse(css)
        .map(|s| doc.select(&s).collect())
        .unwrap_or_default()
}

fn within<'a>(el: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    Selector::parse(css)
        .map(|s| el.select(&s).collect())
        .unwrap_or_default()
}

/// Visible text with whitespace normalized, at most `TEXT_CHARS` characters.
fn text(el: ElementRef) -> (String, bool) {
    let joined = el
        .descendants()
        .filter(|node| {
            !node
                .parent()
                .and_then(ElementRef::wrap)
                .is_some_and(|p| matches!(p.value().name(), "script" | "style" | "noscript"))
        })
        .filter_map(|node| node.value().as_text().map(|t| &*t.text))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    let cut = joined.chars().nth(TEXT_CHARS).is_some();
    (joined.chars().take(TEXT_CHARS).collect(), cut)
}

/// Menus, tables and page chrome, never part of the listing.
// ponytail: listings built with layout tables are missed; write a recipe for those.
fn chrome(el: ElementRef) -> bool {
    std::iter::once(el)
        .chain(el.ancestors().filter_map(ElementRef::wrap))
        .any(|e| {
            matches!(e.value().name(), "nav" | "aside" | "table")
                || (matches!(e.value().name(), "header" | "footer")
                    // A card's own <header> is content.
                    && !e.ancestors().filter_map(ElementRef::wrap).any(|a| {
                        matches!(a.value().name(), "article" | "li")
                    }))
                || matches!(e.value().attr("role"), Some("navigation" | "menu"))
        })
}

/// Names that are safe in CSS and unlikely to be generated per record.
fn stable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphabetic() || matches!(c, '-' | '_'))
}

/// `tag.class` path of the element and up to three ancestors, stopping at a stable id.
fn path(el: ElementRef) -> String {
    let mut segments = Vec::new();
    let elements = std::iter::once(el).chain(el.ancestors().filter_map(ElementRef::wrap));
    for (depth, e) in elements.take(4).enumerate() {
        let v = e.value();
        let mut segment = v.name().to_string();
        if let Some(id) = v.id().filter(|id| depth > 0 && stable(id)) {
            segments.push(format!("{segment}#{id}"));
            break;
        }
        let mut classes = v.classes().filter(|c| stable(c)).collect::<Vec<_>>();
        classes.sort_unstable();
        for class in classes {
            segment.push('.');
            segment.push_str(class);
        }
        segments.push(segment);
    }
    segments.reverse();
    segments.join(" > ")
}

fn primary<'a>(el: ElementRef<'a>, link: Option<&str>) -> Option<ElementRef<'a>> {
    match link {
        Some(css) => within(el, css).into_iter().next(),
        None => Some(el),
    }
}

/// The repeated structure with links that carries the most text.
fn detect(doc: &Html, base: &Url) -> Option<Listing> {
    let mut order = Vec::new();
    let mut groups = HashMap::<String, Vec<ElementRef>>::new();
    for el in select(doc, "li, article, div, section, a[class][href]") {
        if chrome(el) {
            continue;
        }
        let key = path(el);
        let group = groups.entry(key.clone()).or_default();
        if group.is_empty() {
            order.push(key);
        }
        group.push(el);
    }
    let mut best: Option<(usize, Listing)> = None;
    for selector in order {
        let group = &groups[&selector];
        if group.len() < 3 {
            continue;
        }
        let link = if group[0].value().name() == "a" {
            None
        } else if group.iter().all(|e| !within(*e, HEADING_LINK).is_empty()) {
            Some(HEADING_LINK)
        } else {
            Some("a[href]")
        };
        let mut urls = HashSet::new();
        let mut linked = 0;
        let mut score = 0;
        for el in group {
            let Some(url) = primary(*el, link)
                .and_then(|a| a.value().attr("href"))
                .filter(|h| !h.starts_with('#'))
                .and_then(|h| crate::link(base, h).ok())
            else {
                continue;
            };
            linked += 1;
            urls.insert(url);
            score += text(*el).0.len().min(300);
        }
        // Require mostly linked, mostly distinct records.
        if linked < 3 || linked * 5 < group.len() * 4 || urls.len() * 3 < linked * 2 {
            continue;
        }
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            let exact = select(doc, &selector) == *group;
            best = Some((
                score,
                Listing {
                    selector,
                    link,
                    exact,
                },
            ));
        }
    }
    best.map(|(_, listing)| listing)
}

fn parse(html: &str, url: &Url, listing: Option<&Listing>, budget: &mut Budget) -> Page {
    let doc = pirgano_fetch::extract::visible_dom(html);
    let mut page = Page::default();
    let base = select(&doc, "base[href]")
        .first()
        .and_then(|e| e.value().attr("href"))
        .and_then(|h| crate::link(url, h).ok())
        .unwrap_or_else(|| url.clone());
    page.base_override = base != *url;

    if let Some(listing) = listing {
        for el in select(&doc, &listing.selector) {
            if chrome(el) {
                continue;
            }
            let Some(anchor) = primary(el, listing.link) else {
                continue;
            };
            let Some(href) = anchor
                .value()
                .attr("href")
                .and_then(|h| crate::link(&base, h).ok())
            else {
                continue;
            };
            let (body, cut) = text(el);
            budget.truncated |= cut;
            page.items.push(json!({
                "title": text(anchor).0,
                "url": href.as_str(),
                "text": body,
                "_source": url.as_str(),
            }));
            // One more than any limit is enough to report truncation.
            if page.items.len() > 200 {
                break;
            }
        }
    }

    for table in select(&doc, "table") {
        if table.value().attr("role") == Some("presentation") || !within(table, "table").is_empty()
        {
            continue; // layout table
        }
        let mut headers = Vec::new();
        let mut rows = Vec::new();
        let mut columns = 0;
        for tr in within(table, "tr") {
            let cells = tr
                .children()
                .filter_map(ElementRef::wrap)
                .filter(|c| matches!(c.value().name(), "th" | "td"))
                .collect::<Vec<_>>();
            if cells.is_empty() {
                continue;
            }
            budget.truncated |= cells.len() > 64;
            columns = columns.max(cells.len());
            // ponytail: colspan/rowspan are not expanded; expand if real tables need it.
            let values = cells
                .iter()
                .take(64)
                .map(|c| {
                    let (value, cut) = text(*c);
                    budget.truncated |= cut;
                    value
                })
                .collect::<Vec<_>>();
            if headers.is_empty()
                && rows.is_empty()
                && cells.iter().all(|c| c.value().name() == "th")
            {
                headers = values;
                continue;
            }
            let links = within(tr, "a[href]")
                .iter()
                .filter_map(|a| crate::link(&base, a.value().attr("href")?).ok())
                .take(16)
                .map(|u| u.to_string())
                .collect::<Vec<_>>();
            rows.push(json!({"cells": values, "links": links}));
            if rows.len() > 200 {
                break;
            }
        }
        if rows.is_empty() || (columns < 2 && headers.is_empty()) {
            continue;
        }
        page.tables.push(Table {
            caption: within(table, "caption")
                .first()
                .map(|c| text(*c).0)
                .unwrap_or_default(),
            headers,
            rows,
        });
    }

    for a in select(&doc, "a[href]") {
        let v = a.value();
        let Some(target) = v.attr("href").and_then(|h| crate::link(&base, h).ok()) else {
            continue;
        };
        let path = target.path().to_ascii_lowercase();
        let extension = path.rsplit_once('.').map(|(_, e)| e);
        let is_document = extension.is_some_and(|e| DOCUMENTS.contains(&e))
            || v.attr("type") == Some("application/pdf")
            || (v.attr("download").is_some() && target != base);
        if is_document {
            page.documents.push((
                target.to_string(),
                json!({"url": target.as_str(), "text": text(a).0, "_source": url.as_str()}),
            ));
        }
    }

    page.jsonld = pirgano_fetch::extract::extract_jsonld_by_schema(html, &["*".to_string()]);
    // The extractor stops at 16 objects per page.
    budget.truncated |= page.jsonld.len() >= 16;
    // @graph members are already listed on their own.
    for map in page.jsonld.iter_mut().filter_map(Value::as_object_mut) {
        map.remove("@graph");
    }

    (page.next, page.next_selector) = next_link(&doc);
    page
}

fn next_link(doc: &Html) -> (Option<String>, Option<&'static str>) {
    for css in NEXT {
        // Same choice as the recipe engine: first match, then its href.
        if let Some(href) = select(doc, css)
            .first()
            .and_then(|e| e.value().attr("href"))
        {
            return (Some(href.to_string()), Some(css));
        }
    }
    let anchors = select(doc, "a[href]");
    let found = NEXT_TEXT.iter().find_map(|wanted| {
        anchors
            .iter()
            .filter(|a| text(**a).0.to_lowercase() == *wanted)
            .find_map(|a| a.value().attr("href"))
    });
    (
        found.filter(|h| !h.starts_with('#')).map(str::to_string),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = r##"
      <nav><ul><li><a href="/a">Home page</a></li><li><a href="/b">About us</a></li><li><a href="/c">Contact</a></li></ul></nav>
      <ul id="results">
        <li class="card"><h2><a href="/n/1">First record</a></h2><p>Long description one</p><a href="/f/1.PDF">Specs</a></li>
        <li class="card"><h2><a href="/n/2">Second record</a></h2><p>Long description two</p></li>
        <li class="card"><h2><a href="/n/3">Third record</a></h2><p>Long description three</p></li>
      </ul>
      <table><caption>Prices</caption><tr><th>Name</th><th>Price</th></tr><tr><td><a href="/p">A</a></td><td>3</td></tr></table>
      <script type="application/ld+json">{"@graph":[{"@type":"Event","name":"Fair"}]}</script>
      <a rel="next" href="?page=2">Next</a>"##;
    const SECOND: &str = r#"
      <ul id="results">
        <li class="card"><h2><a href="/n/4">Fourth record</a></h2><a href="/f/1.PDF">Specs</a></li>
      </ul>
      <a rel="next" href="?page=1">Next</a>"#;

    async fn offline(url: &str, pages: usize, limit: usize, bodies: &[&str]) -> Result<Value> {
        let mut bodies = bodies.iter();
        crawl(url, pages, limit, move |u| {
            let body = bodies.next().map(|b| b.as_bytes().to_vec());
            async move {
                Ok::<_, anyhow::Error>((u, body.ok_or_else(|| anyhow::anyhow!("HTTP 500"))?))
            }
        })
        .await
    }

    #[tokio::test]
    async fn extracts_and_paginates() {
        let out = offline("https://example.org/list?page=1", 5, 50, &[FIRST, SECOND])
            .await
            .unwrap();
        assert_eq!(out["pages"], 2);
        assert_eq!(out["items"].as_array().unwrap().len(), 4);
        assert_eq!(out["items"][0]["title"], "First record");
        assert_eq!(out["items"][3]["url"], "https://example.org/n/4");
        assert_eq!(out["tables"][0]["headers"], json!(["Name", "Price"]));
        assert_eq!(out["tables"][0]["rows"][0]["cells"], json!(["A", "3"]));
        assert_eq!(out["documents"].as_array().unwrap().len(), 1);
        assert_eq!(out["jsonld"][0]["name"], "Fair");
        assert_eq!(out["warnings"], json!(["pagination loop"]));
        assert_eq!(out["truncated"], false);
    }

    #[tokio::test]
    async fn exported_recipe_replays_the_listing() {
        let out = offline("https://example.org/list", 1, 50, &[FIRST])
            .await
            .unwrap();
        assert_eq!(out["truncated"], true);
        let recipe: crate::Recipe = serde_json::from_value(out["recipe"].clone()).unwrap();
        let base = Url::parse("https://example.org/list").unwrap();
        let (rows, next) = crate::Plan::new(&recipe)
            .unwrap()
            .listing(&base, FIRST, 50)
            .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["title"], "Third record");
        assert_eq!(rows[2]["url"], "https://example.org/n/3");
        assert_eq!(next.as_deref(), Some("?page=2"));
        assert!(out["recipe_toml"].as_str().unwrap().contains("[fields]"));
    }

    #[tokio::test]
    async fn bounded_and_same_origin() {
        let out = offline("https://example.org/", 3, 2, &[FIRST, SECOND])
            .await
            .unwrap();
        assert_eq!(out["pages"], 1);
        assert_eq!(out["items"].as_array().unwrap().len(), 2);
        assert_eq!(out["truncated"], true);

        let away = r#"<a rel="next" href="https://evil.example/2">Next</a>"#;
        let out = offline("https://example.org/", 3, 10, &[away])
            .await
            .unwrap();
        assert_eq!(out["pages"], 1);
        assert!(
            out["warnings"][0]
                .as_str()
                .unwrap()
                .contains("cross-origin")
        );

        assert!(offline("https://example.org/", 21, 10, &[]).await.is_err());
        assert!(offline("https://example.org/", 1, 0, &[]).await.is_err());
        assert!(offline("file:///etc/passwd", 1, 10, &[]).await.is_err());
    }

    #[tokio::test]
    async fn later_failures_keep_partial_results() {
        assert!(offline("https://example.org/", 2, 10, &[]).await.is_err());
        let out = offline("https://example.org/", 2, 10, &[FIRST])
            .await
            .unwrap();
        assert_eq!(out["items"].as_array().unwrap().len(), 3);
        assert_eq!(out["truncated"], true);
    }

    #[test]
    fn selectors_parse() {
        for css in NEXT.iter().chain([&HEADING_LINK]) {
            assert!(Selector::parse(css).is_ok(), "{css}");
        }
    }
}
