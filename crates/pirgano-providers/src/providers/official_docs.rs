//! Search a small set of publishers' own indexes locally. No query is sent to the publisher.
use super::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::{PirganoError, Result};
use pirgano_fetch::Fetcher;
use std::collections::HashSet;
use url::Url;

pub struct OfficialDocs(pub Fetcher);

fn source(word: &str) -> Option<&'static str> {
    Some(match word {
        "python" | "python3" => "https://docs.python.org/3/searchindex.js",
        "docker" => "https://docs.docker.com/sitemap.xml",
        "git" => "https://git-scm.com/sitemap.xml",
        "kubernetes" | "k8s" | "kubectl" => "https://kubernetes.io/en/sitemap.xml",
        "nodejs" | "node.js" => "https://nodejs.org/llms.txt",
        "redis" => "https://redis.io/llms.txt",
        _ => return None,
    })
}

pub(crate) fn index(query: &str) -> Option<&'static str> {
    query.split_whitespace().find_map(|s| {
        source(
            &s.trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase(),
        )
    })
}

fn entries(index: &Url, body: &str) -> Vec<RawHit> {
    if index.path().ends_with(".js") {
        return pirgano_fetch::map::sphinx_pages(body, index)
            .into_iter()
            .map(|p| RawHit::simple(p.url, p.title.unwrap_or_default(), String::new(), None))
            .collect();
    }
    if index.path().ends_with(".xml") {
        return pirgano_fetch::map::parse_sitemap_xml(body)
            .0
            .into_iter()
            .filter_map(|(url, _)| {
                let path = url.strip_prefix(index.origin().ascii_serialization().as_str())?;
                if !path.starts_with('/') {
                    return None;
                }
                if index.host_str() == Some("git-scm.com")
                    && (!path.starts_with("/docs/") || path.matches('/').count() != 2)
                {
                    return None;
                }
                if index.host_str() == Some("kubernetes.io") && !path.starts_with("/docs/") {
                    return None;
                }
                let title = path
                    .trim_end_matches('/')
                    .trim_end_matches(".html")
                    .rsplit('/')
                    .next()?
                    .replace(['-', '_'], " ");
                Some(RawHit::simple(url, title, String::new(), None))
            })
            .collect();
    }
    body.lines()
        .filter_map(|line| {
            let (title, link) = line.trim().strip_prefix("- [")?.split_once("](")?;
            let (href, desc) = link.split_once(')')?;
            let url = index.join(href).ok()?;
            if url.origin() != index.origin()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            Some(RawHit::simple(
                url.into(),
                title.to_owned(),
                desc.trim_start_matches([':', ' '])
                    .chars()
                    .take(400)
                    .collect(),
                None,
            ))
        })
        .collect()
}

fn rank(index: &Url, body: &str, query: &str, limit: usize) -> Vec<RawHit> {
    let lower = query.to_lowercase();
    let terms: HashSet<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            s.len() >= 3
                && source(s).is_none()
                && !crate::general_rank::is_stopword(s)
                && !matches!(*s, "node" | "docs" | "documentation" | "latest" | "html")
        })
        .take(16)
        .collect();
    if terms.is_empty() {
        return vec![];
    }
    let mut ranked = Vec::new();
    for mut h in entries(index, body) {
        let matches = |s: &str| {
            s.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| terms.contains(w))
                .collect::<HashSet<_>>()
                .len()
        };
        let score = matches(&h.title) * 3 + matches(&h.url) + matches(&h.snippet);
        if score == 0 {
            continue;
        }
        h.title = format!("{} · {}", h.title, index.host_str().unwrap_or_default());
        ranked.push((std::cmp::Reverse(score), h.url.len(), h));
    }
    ranked.sort_by_key(|(score, len, _)| (*score, *len));
    ranked
        .into_iter()
        .take(limit.min(3))
        .map(|(_, _, h)| h)
        .collect()
}

#[async_trait]
impl SearchProvider for OfficialDocs {
    fn name(&self) -> &'static str {
        "official_docs"
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(address) = index(&q.query) else {
            return Ok(vec![]);
        };
        let url = Url::parse(address).expect("fixed documentation index");
        let key = format!("docs-index:v1:{address}");
        let body =
            if let Some(body) = self.0.cache().get_kv(&key).await {
                body
            } else {
                let body = self.0.fetch_raw_text(address).await?.ok_or_else(|| {
                    PirganoError::Provider {
                        provider: self.name().into(),
                        message: "documentation index unavailable".into(),
                    }
                })?;
                if body
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("<!doctype html")
                {
                    return Ok(vec![]);
                }
                self.0.cache().put_kv(&key, &body, 86400).await;
                body
            };
        Ok(rank(&url, &body, &q.query, q.limit))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn docs_require_a_product_and_an_index_match() {
        assert!(index("digital copyright").is_none());
        let u = Url::parse(index("Node.js Buffer").unwrap()).unwrap();
        let fixture = "- [Buffer](https://nodejs.org/api/buffer.md): Binary data\n- [Buffer](https://other.invalid/buffer): external";
        let hits = rank(&u, fixture, "Node.js Buffer", 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Binary data");
        assert!(rank(&u, fixture, "Node.js", 3).is_empty());
    }
}
