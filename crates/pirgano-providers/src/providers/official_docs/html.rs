//! Read a single, named publisher index. This never follows the links.
use super::{RawHit, Url, collapse_ws};
use pirgano_fetch::extract::visible_dom;
use scraper::{ElementRef, Selector};

const MAX_LINKS: usize = 12_000;
fn label(element: ElementRef<'_>) -> String {
    collapse_ws(&element.text().collect::<String>())
}

fn allowed(index: &Url, url: &Url) -> bool {
    if url.origin() != index.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url == index
    {
        return false;
    }
    let path = url.path();
    match index.host_str() {
        Some("doc.rust-lang.org") => path.starts_with("/std/") && path.ends_with(".html"),
        Some("pkg.go.dev") => path.len() > 1 && !path.contains('.') && !path.contains('@'),
        Some("www.postgresql.org") => path.starts_with("/docs/current/") && path.ends_with(".html"),
        Some("www.php.net") => path.starts_with("/manual/en/") && path.ends_with(".php"),
        Some("www.gnu.org") => {
            path.starts_with("/software/bash/manual/html_node/") && path.ends_with(".html")
        }
        Some("www.sqlite.org") => path.ends_with(".html"),
        Some("www.typescriptlang.org") => path.starts_with("/docs/handbook/"),
        Some("nginx.org") => path.starts_with("/en/docs/") && path.ends_with(".html"),
        _ => false,
    }
}

pub(super) fn links(index: &Url, html: &str) -> Vec<RawHit> {
    let doc = visible_dom(html);
    let links = Selector::parse("a[href]").expect("constant selector");
    doc.select(&links)
        .take(MAX_LINKS)
        .filter_map(|anchor| {
            let href = anchor.attr("href")?.trim();
            if href.starts_with('#') {
                return None;
            }
            let mut url = index.join(href).ok()?;
            url.set_fragment(None);
            if index.host_str() == Some("pkg.go.dev")
                && let Some((package, version)) = url.path().split_once("@go")
            {
                if !version
                    .split('.')
                    .all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                {
                    return None;
                }
                let package = package.to_string();
                url.set_path(&package);
            }
            if !allowed(index, &url) {
                return None;
            }
            let mut title = label(anchor);
            if title.is_empty() || title.len() > 512 {
                return None;
            }
            // A book index can link many distinct terms to one section. Read
            // the term belonging to *this* anchor before URL deduplication.
            // Never copy text across adjacent entries or other links.
            if index.host_str() == Some("www.postgresql.org")
                && anchor.value().classes().any(|c| c == "indexterm")
                && let Some(parent) = anchor.parent().and_then(ElementRef::wrap)
                && parent.value().name() == "dt"
                && let Some(text) = anchor.prev_sibling().and_then(|n| n.value().as_text())
            {
                let term = collapse_ws(text.trim().trim_end_matches(','));
                if !term.is_empty() && term.len() <= 160 && !term.eq_ignore_ascii_case(&title) {
                    title = format!("{term} · {title}");
                }
            }
            Some(RawHit::simple(url.into(), title, String::new(), None))
        })
        .collect()
}

// The manual uses the same canonical URL for every option. Score sections
// independently before URL deduplication so the most relevant excerpt survives.
pub(super) fn manual(index: &Url, html: &str, query: &str) -> Vec<RawHit> {
    let doc = visible_dom(html);
    let paragraphs = Selector::parse("p.level0, p.level1").expect("constant selector");
    let option = Selector::parse("span.nroffip").expect("constant selector");
    let mut sections = Vec::new();
    let mut current: Option<(String, String)> = None;
    for p in doc.select(&paragraphs).take(MAX_LINKS) {
        if p.value().classes().any(|c| c == "level0") {
            sections.extend(current.take());
            if let Some(span) = p.select(&option).next() {
                let name = label(span);
                if name.starts_with('-') && name.len() < 200 {
                    current = Some((name, String::new()));
                }
            }
        } else if let Some((_, text)) = &mut current
            && text.len() < 8192
        {
            text.push_str(&label(p));
            text.push(' ');
        }
    }
    sections.extend(current);
    sections
        .into_iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(name, body)| {
            let snippet = crate::excerpt(&body, query, 299);
            RawHit::simple(index.to_string(), name, snippet, None)
        })
        .collect()
}
