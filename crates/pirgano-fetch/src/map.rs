use crate::fetcher::Fetcher;
use pirgano_core::{MapRequest, MapResponse, MappedUrl, SourceTrust};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Instant;
use url::Url;

static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\((https?://[^)\s]+)\)").unwrap());

pub async fn map_domain(fetcher: &Fetcher, req: &MapRequest) -> MapResponse {
    let start = Instant::now();
    let base_url = normalize_base(&req.domain);
    let domain = base_url
        .host_str()
        .unwrap_or(&req.domain)
        .to_ascii_lowercase();

    let query = req
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Rank before truncating so that a match beyond the first page can win.
    let scan_limit = if query.is_some() { 12_000 } else { req.limit };
    let mut urls: Vec<MappedUrl> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut llms_txt_preview: Option<String> = None;

    // 1. Try /llms.txt (AI-native site map)
    if let Ok(llms_url) = base_url.join("/llms.txt") {
        if let Ok(Some(body)) = fetcher.fetch_raw_text(llms_url.as_str()).await {
            if !body.trim().is_empty() && !body.trim_start().starts_with("<!") {
                llms_txt_preview = Some(body.chars().take(1_200).collect());
                for cap in MD_LINK_RE.captures_iter(&body).take(scan_limit) {
                    let title = cap.get(1).map(|m| m.as_str().trim().to_string());
                    let u = cap
                        .get(2)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    if matches_filter(&u, &req.filter) && seen.insert(u.clone()) {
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
    let mut sitemap_urls = Vec::new();
    if let Ok(robots_url) = base_url.join("/robots.txt") {
        if let Ok(Some(body)) = fetcher.fetch_raw_text(robots_url.as_str()).await {
            let parsed = crate::robots::RobotsRules::parse(&body, "pirgano");
            sitemap_urls.extend(parsed.sitemaps);
        }
    }
    if sitemap_urls.is_empty() {
        if let Ok(default_sm) = base_url.join("/sitemap.xml") {
            sitemap_urls.push(default_sm.to_string());
        }
    }

    let mut visited_sitemaps = HashSet::new();
    let mut queue: Vec<String> = sitemap_urls.into_iter().take(4).collect();
    while let Some(sm_url) = queue.pop() {
        if urls.len() >= scan_limit || visited_sitemaps.len() >= 6 {
            break;
        }
        if !visited_sitemaps.insert(sm_url.clone()) {
            continue;
        }
        if let Ok(Some(xml)) = fetcher.fetch_raw_text_prefix(&sm_url, 512 * 1024).await {
            let (entries, child_sitemaps) = parse_sitemap_xml(&xml);
            for (loc, lastmod) in entries {
                if urls.len() >= scan_limit {
                    break;
                }
                if matches_filter(&loc, &req.filter) && seen.insert(loc.clone()) {
                    urls.push(MappedUrl {
                        url: loc,
                        title: None,
                        lastmod,
                        discovered_via: "sitemap.xml".to_string(),
                    });
                }
            }
            for child in child_sitemaps.into_iter().take(4) {
                if !visited_sitemaps.contains(&child) {
                    queue.push(child);
                }
            }
        }
    }

    // When the site map misses, try a Sphinx documentation index under the given base
    // path. Parse only the JSON payload, never execute a site's JavaScript.
    if let Some(q) = query {
        rank_site(&mut urls, &domain, q);
        if urls.is_empty()
            && let Ok(index) = base_url.join("searchindex.js")
            && let Ok(Some(body)) = fetcher.fetch_raw_text(index.as_str()).await
        {
            urls = sphinx_pages(&body, &index)
                .into_iter()
                .filter(|p| matches_filter(&p.url, &req.filter))
                .take(scan_limit)
                .collect();
            rank_site(&mut urls, &domain, q);
        }
    }

    // 3. Optional Common Crawl CDX API (free, keyless)
    if req.include_common_crawl && urls.len() < req.limit {
        let remaining = req.limit - urls.len();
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
                        if matches_filter(u, &req.filter) && seen.insert(u.to_string()) {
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
    urls.truncate(req.limit);

    MapResponse {
        domain,
        urls,
        llms_txt_preview,
        latency_ms: start.elapsed().as_millis() as u64,
        source_trust: SourceTrust::UntrustedWeb,
    }
}

fn normalize_base(input: &str) -> Url {
    let trimmed = input.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Url::parse(trimmed).unwrap_or_else(|_| Url::parse("https://example.com").unwrap())
    } else {
        Url::parse(&format!("https://{trimmed}"))
            .unwrap_or_else(|_| Url::parse("https://example.com").unwrap())
    }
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
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut urls = Vec::new();
    let mut child_sitemaps = Vec::new();
    let mut in_sitemap = false;
    let mut in_url = false;
    let mut current_tag = String::new();
    let mut cur_loc: Option<String> = None;
    let mut cur_lastmod: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "sitemap" {
                    in_sitemap = true;
                    cur_loc = None;
                } else if name == "url" {
                    in_url = true;
                    cur_loc = None;
                    cur_lastmod = None;
                }
                current_tag = name;
            }
            Ok(Event::Text(e)) => {
                if let Ok(txt) = e.unescape() {
                    let s = txt.trim().to_string();
                    if !s.is_empty() {
                        if current_tag == "loc" {
                            cur_loc = Some(s);
                        } else if current_tag == "lastmod" {
                            cur_lastmod = Some(s);
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "sitemap" && in_sitemap {
                    if let Some(loc) = cur_loc.take() {
                        child_sitemaps.push(loc);
                    }
                    in_sitemap = false;
                } else if name == "url" && in_url {
                    if let Some(loc) = cur_loc.take() {
                        urls.push((loc, cur_lastmod.take()));
                    }
                    in_url = false;
                }
                current_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    (urls, child_sitemaps)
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

fn rank_site(urls: &mut Vec<MappedUrl>, domain: &str, query: &str) {
    let lower = query.to_lowercase();
    let terms: HashSet<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .take(32)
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
        let title = page.title.as_deref().unwrap_or("").to_lowercase();
        let path = url.path().to_lowercase();
        let words = |s: &str| {
            s.split(|c: char| !c.is_alphanumeric())
                .filter(|w| terms.contains(*w))
                .collect::<HashSet<_>>()
                .len()
        };
        let score = words(&title) * 2 + words(&path);
        if score > 0 {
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
