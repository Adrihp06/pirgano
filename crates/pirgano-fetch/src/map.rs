use crate::fetcher::Fetcher;
use crate::html::{Job, Work};
use pirgano_core::tokens::fold_letter;
use pirgano_core::{MapRequest, MapResponse, MappedUrl, SourceTrust};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Instant;
use url::Url;

static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\((https?://[^)\s]+)\)").unwrap());

pub async fn map_domain(fetcher: &Fetcher, req: &MapRequest) -> MapResponse {
    let start = Instant::now();
    let empty = |domain: String, warning: &str| MapResponse {
        domain,
        index_url: None,
        urls: Vec::new(),
        llms_txt_preview: None,
        latency_ms: start.elapsed().as_millis() as u64,
        source_trust: SourceTrust::UntrustedWeb,
        warnings: vec![warning.to_string()],
    };
    let Some(base_url) = normalize_base(&req.domain) else {
        return empty(String::new(), "invalid HTTP(S) site URL");
    };
    let domain = base_url.host_str().unwrap_or_default().to_owned();
    if req.limit == 0 {
        return empty(domain, "limit must be positive");
    }
    if req.from_page && req.include_common_crawl {
        return empty(
            domain,
            "from_page cannot be combined with include_common_crawl",
        );
    }
    const MAX_URLS: usize = 1_000;
    let limit = req.limit.min(MAX_URLS);
    let site = fetcher.for_origin(&base_url);
    // Read the rules once and reuse them for discovery files. If permission
    // cannot be established, never start mapping a substitute domain.
    let Ok(rules) = site.robots_rules(&base_url).await else {
        return empty(
            domain,
            "site unavailable or robots.txt could not be checked",
        );
    };
    let on_site = |raw: &str| {
        Url::parse(raw).is_ok_and(|url| {
            url.origin() == base_url.origin()
                && url.username().is_empty()
                && url.password().is_none()
        })
    };
    let keep = |url: &str| on_site(url) && matches_filter(url, &req.filter);

    let query = req
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Rank before truncating so that a match beyond the first page can win.
    let scan_limit = if query.is_some() { 12_000 } else { limit };
    let mut warnings = Vec::new();
    if req.limit > limit {
        warnings.push(format!("limit reduced to {limit} URLs"));
    }
    // A caller-selected directory is a closed discovery mode. Even a failed
    // read or a keyword miss must not expand the search to other endpoints.
    if req.from_page {
        let Ok((mut page, body)) = site.documentation_index(&base_url).await else {
            return empty(
                domain,
                "directory page unavailable or blocked by robots.txt",
            );
        };
        page.set_fragment(None);
        let Ok(permit) = site.semaphore.clone().acquire_owned().await else {
            return empty(domain, "fetch queue closed");
        };
        let job = DirectoryJob {
            page: page.clone(),
            filter: req.filter.clone(),
        };
        let (read, _) = site.readers.read(job, body.into_bytes(), permit).await;
        let (mut urls, found) = match read {
            Ok(read) => read,
            Err(failure) => return empty(domain, &failure.to_string()),
        };
        warnings.extend(found);
        if let Some(q) = query {
            rank_site(&mut urls, &domain, q);
        }
        let mut seen = HashSet::new();
        urls.retain(|p| seen.insert(p.url.clone()));
        urls.truncate(limit);
        return MapResponse {
            domain,
            index_url: Some(page.to_string()),
            urls,
            warnings,
            llms_txt_preview: None,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        };
    }
    let mut discovered = false;
    let mut urls: Vec<MappedUrl> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut llms_txt_preview: Option<String> = None;

    // 1. Try /llms.txt (AI-native site map)
    if let Ok(llms_url) = base_url.join("/llms.txt") {
        if let Ok((_, body)) = site.documentation_index(&llms_url).await {
            if !body.trim().is_empty() && !body.trim_start().starts_with("<!") {
                discovered = true;
                llms_txt_preview = Some(body.chars().take(1_200).collect());
                for cap in MD_LINK_RE.captures_iter(&body).take(12_000) {
                    if urls.len() >= scan_limit {
                        break;
                    }
                    let title = cap.get(1).map(|m| m.as_str().trim().to_string());
                    let u = cap
                        .get(2)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    if keep(&u) && seen.insert(u.clone()) {
                        urls.push(MappedUrl {
                            url: u,
                            title,
                            lastmod: None,
                            discovered_via: "llms.txt".to_string(),
                        });
                    }
                }
            }
        }
    }

    // 2. Discover sitemaps via /robots.txt + default /sitemap.xml
    let mut sitemap_urls: Vec<_> = rules
        .sitemaps
        .into_iter()
        .filter(|url| on_site(url))
        .take(4)
        .collect();
    let advertised = !sitemap_urls.is_empty();
    if sitemap_urls.is_empty() {
        if let Ok(default_sm) = base_url.join("/sitemap.xml") {
            sitemap_urls.push(default_sm.to_string());
        }
    }

    let mut visited_sitemaps = HashSet::new();
    let mut queue = sitemap_urls;
    while let Some(sm_url) = queue.pop() {
        if urls.len() >= scan_limit || visited_sitemaps.len() >= 6 {
            break;
        }
        if !visited_sitemaps.insert(sm_url.clone()) {
            continue;
        }
        let Ok(parsed) = Url::parse(&sm_url) else {
            continue;
        };
        if let Ok((_, xml)) = site.index_text(&parsed, Some(512 * 1024)).await {
            let Sitemap {
                entries,
                children: child_sitemaps,
                complete,
            } = read_sitemap(&xml);
            discovered |= complete || !entries.is_empty();
            if !complete && !warnings.iter().any(|w| w.starts_with("incomplete sitemap")) {
                warnings.push(
                    "incomplete sitemap or unexpected XML. Only complete entries were used".into(),
                );
            }
            for (loc, lastmod) in entries {
                if urls.len() >= scan_limit {
                    break;
                }
                if keep(&loc) && seen.insert(loc.clone()) {
                    urls.push(MappedUrl {
                        url: loc,
                        title: None,
                        lastmod,
                        discovered_via: "sitemap.xml".to_string(),
                    });
                }
            }
            for child in child_sitemaps.into_iter().filter(|u| on_site(u)).take(4) {
                if !visited_sitemaps.contains(&child) {
                    queue.push(child);
                }
            }
        } else if advertised && !warnings.iter().any(|w| w.starts_with("could not read")) {
            warnings.push("could not read one or more advertised sitemaps".into());
        }
    }

    // When the site map misses, try a Sphinx documentation index under the given base
    // path. Parse only the JSON payload, never execute a site's JavaScript.
    if let Some(q) = query {
        rank_site(&mut urls, &domain, q);
        if urls.is_empty()
            && let Ok(index) = base_url.join("searchindex.js")
            && let Ok((index, body)) = site.documentation_index(&index).await
        {
            urls = sphinx_pages(&body, &index)
                .into_iter()
                .filter(|p| keep(&p.url))
                .take(scan_limit)
                .collect();
            rank_site(&mut urls, &domain, q);
        }
    }

    // 3. Optional Common Crawl CDX API (free, keyless)
    if req.include_common_crawl && urls.len() < limit {
        let remaining = limit - urls.len();
        let cdx_url = format!(
            "https://index.commoncrawl.org/CC-MAIN-2025-18-index?url={domain}/*&output=json&limit={remaining}&filter=status:200&filter=mime:text/html"
        );
        if let Ok(Some(body)) = fetcher.fetch_raw_text(&cdx_url).await {
            for line in body.lines() {
                if urls.len() >= scan_limit {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                    if let Some(u) = v.get("url").and_then(|x| x.as_str()) {
                        if keep(u) && seen.insert(u.to_string()) {
                            urls.push(MappedUrl {
                                url: u.to_string(),
                                title: None,
                                lastmod: v
                                    .get("timestamp")
                                    .and_then(|x| x.as_str())
                                    .map(String::from),
                                discovered_via: "common_crawl_cdx".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    if req.include_common_crawl
        && let Some(q) = query
    {
        rank_site(&mut urls, &domain, q);
    }
    urls.truncate(limit);
    if !discovered && urls.is_empty() && warnings.is_empty() {
        warnings.push("no readable site index found".into());
    }

    MapResponse {
        domain,
        index_url: None,
        urls,
        llms_txt_preview,
        warnings,
        latency_ms: start.elapsed().as_millis() as u64,
        source_trust: SourceTrust::UntrustedWeb,
    }
}

fn normalize_base(input: &str) -> Option<Url> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') {
        return None;
    }
    let url = if trimmed.contains("://") {
        Url::parse(trimmed).ok()?
    } else {
        Url::parse(&format!("https://{trimmed}")).ok()?
    };
    (matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

#[test]
fn invalid_sites_have_no_network_fallback() {
    for s in [
        "",
        "ftp://files.example.org",
        "https://",
        "not a domain",
        "/path",
        "https://u:pass@example.org",
    ] {
        assert!(normalize_base(s).is_none(), "{s}");
    }
    assert_eq!(
        normalize_base("docs.example.org/api/").unwrap().as_str(),
        "https://docs.example.org/api/"
    );
}

fn matches_filter(url: &str, filter: &Option<String>) -> bool {
    match filter {
        Some(f) if !f.trim().is_empty() => {
            url.to_ascii_lowercase().contains(&f.to_ascii_lowercase())
        }
        _ => true,
    }
}

pub fn parse_sitemap_xml(xml: &str) -> (Vec<(String, Option<String>)>, Vec<String>) {
    let parsed = read_sitemap(xml);
    (parsed.entries, parsed.children)
}

#[derive(Default)]
struct Sitemap {
    entries: Vec<(String, Option<String>)>,
    children: Vec<String>,
    complete: bool,
}

// Sites often return the first 512 KiB of a large sitemap. Keep only closed
// records and tell the caller if the document ended early. Restrict loc and
// lastmod to direct children so that image:loc cannot replace the page URL.
fn read_sitemap(xml: &str) -> Sitemap {
    let mut reader = Reader::from_str(xml);
    let mut result = Sitemap::default();
    let mut depth = 0usize;
    let mut index = None;
    let mut record = false;
    let mut loc = String::new();
    let mut modified = String::new();
    let mut tag = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > 64 {
                    break;
                }
                let name = e.local_name();
                match depth {
                    1 if index.is_none() => {
                        index = match name.as_ref() {
                            b"urlset" => Some(false),
                            b"sitemapindex" => Some(true),
                            _ => break,
                        }
                    }
                    1 => break,
                    2 => {
                        record = matches!(
                            (index, name.as_ref()),
                            (Some(true), b"sitemap") | (Some(false), b"url")
                        );
                        loc.clear();
                        modified.clear();
                    }
                    3 if record => {
                        tag = match name.as_ref() {
                            b"loc" => Some(true),
                            b"lastmod" => Some(false),
                            _ => None,
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) if depth == 0 => {
                if index.is_some()
                    || !matches!(e.local_name().as_ref(), b"urlset" | b"sitemapindex")
                {
                    break;
                }
                index = Some(e.local_name().as_ref() == b"sitemapindex");
            }
            Ok(e @ (Event::Text(_) | Event::CData(_))) if depth == 3 && tag.is_some() => {
                let value = match e {
                    Event::Text(text) => text.unescape().ok().map(|t| t.into_owned()),
                    Event::CData(text) => {
                        std::str::from_utf8(text.as_ref()).ok().map(str::to_owned)
                    }
                    _ => None,
                };
                let Some(value) = value else {
                    break;
                };
                if tag == Some(true) {
                    loc.push_str(&value);
                } else {
                    modified.push_str(&value);
                }
            }
            Ok(Event::End(_)) if depth > 0 => {
                if depth == 3 {
                    tag = None;
                }
                if depth == 2 && record && !loc.trim().is_empty() {
                    let url = loc.trim().to_owned();
                    if index == Some(true) {
                        result.children.push(url);
                    } else {
                        let date = modified.trim();
                        result
                            .entries
                            .push((url, (!date.is_empty()).then(|| date.to_owned())));
                    }
                }
                depth -= 1;
            }
            Ok(Event::Eof) => {
                result.complete = index.is_some() && depth == 0;
                break;
            }
            Ok(Event::DocType(_)) | Err(_) => break,
            _ => {}
        }
    }
    result
}

#[test]
fn sitemap_distinguishes_closed_records_and_nested_image_links() {
    let doc = r#"<urlset xmlns:image="urn:image"><url><loc><![CDATA[https://docs.example/page?a=1&b=2]]></loc>
        <image:image><image:loc>https://docs.example/cover</image:loc></image:image>
        <lastmod>2026-03-04</lastmod></url>"#;
    let partial = read_sitemap(doc);
    assert!(!partial.complete);
    assert_eq!(
        partial.entries,
        vec![(
            "https://docs.example/page?a=1&b=2".into(),
            Some("2026-03-04".into())
        )]
    );
    let full = read_sitemap(&format!("{doc}</urlset>"));
    assert!(full.complete);
    assert_eq!(full.entries, partial.entries);
    assert!(!read_sitemap("<html><url><loc>junk</loc></url></html>").complete);
    assert!(read_sitemap("<urlset/>").complete);
    let index = read_sitemap(
        "<sitemapindex><sitemap><loc>https://docs.example/index?a=b&amp;c=d</loc></sitemap></sitemapindex>",
    );
    assert_eq!(index.children, ["https://docs.example/index?a=b&c=d"]);
}

pub fn sphinx_pages(body: &str, index: &Url) -> Vec<MappedUrl> {
    #[derive(serde::Deserialize)]
    struct Index {
        docnames: Vec<String>,
        titles: Vec<String>,
    }
    let Some(data) = body
        .trim()
        .trim_end_matches(';')
        .strip_prefix("Search.setIndex(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return vec![];
    };
    let Ok(data) = serde_json::from_str::<Index>(data) else {
        return vec![];
    };
    data.docnames
        .into_iter()
        .zip(data.titles)
        .take(12_000)
        .filter_map(|(name, title)| {
            let url = index.join(&format!("{name}.html")).ok()?;
            if url.origin() != index.origin() {
                return None;
            }
            Some(MappedUrl {
                url: url.into(),
                title: Some(title),
                lastmod: None,
                discovered_via: "searchindex.js".into(),
            })
        })
        .collect()
}

/// The links of a directory page, and the warnings about them.
#[derive(Serialize, Deserialize)]
pub(crate) struct DirectoryJob {
    page: Url,
    filter: Option<String>,
}

impl From<DirectoryJob> for Job {
    fn from(job: DirectoryJob) -> Self {
        Self::Directory(job)
    }
}

impl Work for DirectoryJob {
    type Answer = (Vec<MappedUrl>, Vec<String>);

    fn run(&self, body: &[u8]) -> Self::Answer {
        let (html, mut warnings) = (String::from_utf8_lossy(body), Vec::new());
        let links = page_links(&self.page, &html, &self.filter, &mut warnings);
        (links, warnings)
    }
}

/// Extract link labels without fetching a single target. Unlike the 120-link
/// reading preview, a directory must be scanned before ranking and deduping.
fn page_links(
    page: &Url,
    body: &str,
    filter: &Option<String>,
    warnings: &mut Vec<String>,
) -> Vec<MappedUrl> {
    const MAX_LINKS: usize = 12_000;
    let doc = crate::extract::visible_dom(body);
    let selector = scraper::Selector::parse("a[href]").expect("constant selector");
    let bases = scraper::Selector::parse("base[href]").expect("constant selector");
    let base = doc
        .select(&bases)
        .next()
        .and_then(|el| el.value().attr("href"))
        .and_then(|href| page.join(href.trim()).ok())
        .unwrap_or_else(|| page.clone());
    let mut links = Vec::new();
    for (n, anchor) in doc.select(&selector).enumerate() {
        if n == MAX_LINKS {
            warnings.push(format!("directory scan limited to {MAX_LINKS} links"));
            break;
        }
        let href = anchor.value().attr("href").unwrap_or_default().trim();
        if href.is_empty() || href.starts_with('#') || href.len() > 4096 {
            continue;
        }
        let Ok(mut url) = base.join(href) else {
            continue;
        };
        url.set_fragment(None);
        if url.origin() != page.origin()
            || !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url == *page
            || url.as_str().len() > 4096
            || !matches_filter(url.as_str(), filter)
        {
            continue;
        }
        let title = anchor
            .text()
            .flat_map(str::split_whitespace)
            .take(100)
            .collect::<Vec<_>>()
            .join(" ");
        let title = if title.is_empty() {
            anchor
                .value()
                .attr("aria-label")
                .or_else(|| anchor.value().attr("title"))
                .unwrap_or("")
                .trim()
        } else {
            &title
        };
        links.push(MappedUrl {
            url: url.into(),
            title: (!title.is_empty()).then(|| title.chars().take(320).collect()),
            lastmod: None,
            discovered_via: "html".into(),
        });
    }
    links
}

fn rank_site(urls: &mut Vec<MappedUrl>, domain: &str, query: &str) {
    let fold = |s: &str| s.chars().map(fold_letter).collect::<String>();
    let lower = fold(&query.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut terms: HashSet<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .take(32)
        .collect();
    let function_word = |word: &str| {
        matches!(
            word,
            "de" | "del"
                | "la"
                | "el"
                | "los"
                | "las"
                | "en"
                | "para"
                | "y"
                | "the"
                | "of"
                | "and"
                | "for"
                | "le"
                | "du"
                | "les"
                | "des"
                | "et"
                | "die"
                | "der"
                | "das"
                | "und"
                | "di"
                | "il"
                | "da"
                | "do"
        )
    };
    if terms.iter().any(|term| !function_word(term)) {
        terms.retain(|term| !function_word(term));
    }
    let unsegmented: Vec<_> = terms
        .iter()
        .copied()
        .filter(|term| {
            term.chars().count() > 1
                && term
                    .chars()
                    .all(|c| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'))
        })
        .collect();
    let mut ranked = Vec::new();
    for page in urls.drain(..) {
        let Ok(url) = Url::parse(&page.url) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str() != Some(domain)
            || !url.username().is_empty()
            || url.password().is_some()
        {
            continue;
        }
        let title = fold(page.title.as_deref().unwrap_or(""));
        let path = fold(&percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy());
        let matches = |s: &str| {
            let mut found = s
                .split(|c: char| !c.is_alphanumeric())
                .filter_map(|w| terms.get(w).copied())
                .collect::<HashSet<_>>();
            found.extend(unsegmented.iter().copied().filter(|w| s.contains(w)));
            found
        };
        let in_title = matches(&title);
        let in_path = matches(&path);
        let coverage = in_title.union(&in_path).count();
        if coverage > 0 {
            // A short URL or a word repeated in both paths and labels must
            // not displace an exact label or one covering more query terms.
            let score = (title == lower, coverage, in_title.len(), in_path.len());
            ranked.push((std::cmp::Reverse(score), path.len(), page));
        }
    }
    ranked.sort_by_key(|(score, len, _)| (*score, *len));
    urls.extend(ranked.into_iter().map(|(_, _, p)| p));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_prioritises_the_exact_title_and_distinct_words() {
        let page = Url::parse("https://example.org/").unwrap();
        let body = r#"<a href="/energy">Énergie et habitat</a>
            <a href="/guides/energy/topics">Énergie</a>
            <a href="/habitat">Habitat</a><a href="/autre">Art et design</a>
            <a href="/city">東京都の交通案内</a>"#;
        let entries = page_links(&page, body, &None, &mut Vec::new());
        for (q, expected, count) in [
            ("energie", "Énergie", 2),
            ("habitat et energie", "Énergie et habitat", 3),
            ("交通", "東京都の交通案内", 1),
        ] {
            let mut ranked = entries.clone();
            rank_site(&mut ranked, "example.org", q);
            assert_eq!(ranked.len(), count);
            assert_eq!(ranked[0].title.as_deref(), Some(expected));
        }
    }
    #[test]
    fn directory_uses_the_effective_base_and_restricts_links_to_the_page_origin() {
        let page = Url::parse("https://example.org/catalogue/").unwrap();
        let body = r##"<base href="/guides/">
            <a href="r%C3%ADo">Nivel <em>hídrico</em></a>
            <a href="/abc" aria-label="Mapa"></a>
            <a href="/catalogue/#anchor">Self</a>
            <a href="//example.org:8443/other">Different port</a>
            <a href="http://example.org/other">Other scheme</a>
            <a href="https://x@example.org/other">Credentials</a>
            <a href="javascript:alert(1)">Script</a>
            <a href="#intro">Intro</a>
            <aside hidden><a href="/invisible">Hidden</a></aside>"##;
        let mut warnings = Vec::new();
        let mut links = page_links(&page, body, &None, &mut warnings);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].title.as_deref(), Some("Nivel hídrico"));
        assert_eq!(links[1].title.as_deref(), Some("Mapa"));
        rank_site(&mut links, "example.org", "rio");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://example.org/guides/r%C3%ADo");
        assert_eq!(links[0].discovered_via, "html");
        assert!(warnings.is_empty());
        let other = r#"<base href="https://other.example/"><a href="/doc">Article</a>"#;
        assert!(page_links(&page, other, &None, &mut warnings).is_empty());
    }

    #[test]
    fn directory_has_a_bounded_scan_and_reports_incomplete_lists() {
        let page = Url::parse("https://example.org/").unwrap();
        let html = "<a href='/ignored'>no</a>".repeat(12_000) + "<a href='/article'>late</a>";
        let mut warnings = Vec::new();
        let result = page_links(&page, &html, &Some("article".into()), &mut warnings);
        assert!(result.is_empty());
        assert_eq!(warnings.len(), 1);
    }
    #[test]
    fn sphinx_uses_the_docs_base_and_only_reads_json() {
        let index = Url::parse("https://docs.org/3/searchindex.js").unwrap();
        let pages = sphinx_pages(
            r#"Search.setIndex({"docnames":["library/asyncio","//elsewhere.test/a"],"titles":["Asyncio","Other"]});"#,
            &index,
        );
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].url, "https://docs.org/3/library/asyncio.html");
        assert!(sphinx_pages("Search.setIndex(run())", &index).is_empty());
    }
    #[test]
    fn site_query_ranks_titles_and_rejects_external_links() {
        let mut urls = [
            "https://docs.org/data",
            "https://docs.org/other",
            "https://docs.org.evil.test/data/table",
            "https://docs.org/table",
        ]
        .into_iter()
        .map(|url| MappedUrl {
            url: url.into(),
            title: url.ends_with("/table").then(|| "Data Table".into()),
            lastmod: None,
            discovered_via: "llms.txt".into(),
        })
        .collect();
        rank_site(&mut urls, "docs.org", "DATA table");
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0].url, "https://docs.org/table");
    }
}
