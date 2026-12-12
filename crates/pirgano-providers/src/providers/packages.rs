use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::Result;
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Unified developer package registry provider covering official public APIs of
/// **crates.io** (Rust), **npm** (JS/TS), and **PyPI** (Python exact package lookup).
pub struct PackagesProvider {
    client: Client,
}

impl PackagesProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Debug, Deserialize)]
struct CratesResp {
    #[serde(default)]
    crates: Vec<CrateItem>,
}

#[derive(Debug, Deserialize)]
struct CrateItem {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    newest_version: Option<String>,
    #[serde(default)]
    documentation: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NpmResp {
    #[serde(default)]
    objects: Vec<NpmObj>,
}

#[derive(Debug, Deserialize)]
struct NpmObj {
    package: NpmPkg,
}

#[derive(Debug, Deserialize)]
struct NpmPkg {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    links: Option<NpmLinks>,
}

#[derive(Debug, Deserialize)]
struct NpmLinks {
    #[serde(default)]
    npm: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PypiResp {
    info: PypiInfo,
}

#[derive(Debug, Deserialize)]
struct PypiInfo {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    project_url: Option<String>,
}

fn strip_lang_words(q: &str) -> String {
    const DROP: &[&str] = &[
        "rust",
        "crate",
        "crates",
        "cargo",
        "npm",
        "node",
        "nodejs",
        "javascript",
        "typescript",
        "python",
        "pypi",
        "pip",
        "package",
        "library",
        "lib",
        "sdk",
        "framework",
    ];
    let kept: Vec<&str> = q
        .split_whitespace()
        .filter(|w| !DROP.contains(&w.to_ascii_lowercase().as_str()))
        .collect();
    if kept.is_empty() {
        q.to_string()
    } else {
        kept.join(" ")
    }
}

#[async_trait]
impl SearchProvider for PackagesProvider {
    fn name(&self) -> &'static str {
        "packages"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }
        let lc = cleaned.to_ascii_lowercase();
        let want_rust = lc.contains("rust") || lc.contains("crate") || lc.contains("cargo");
        let want_npm = lc.contains("npm")
            || lc.contains("node")
            || lc.contains("javascript")
            || lc.contains("typescript")
            || lc.contains("react")
            || lc.contains("nextjs");
        let want_pypi = lc.contains("python") || lc.contains("pypi") || lc.contains("pip");

        let (do_crates, do_npm, do_pypi) = if want_rust || want_npm || want_pypi {
            (want_rust, want_npm, want_pypi)
        } else {
            (true, true, false)
        };

        let search_term = strip_lang_words(&cleaned);
        let per = q.limit.clamp(3, 6).to_string();

        let c_crates = self.client.clone();
        let term_c = search_term.clone();
        let per_c = per.clone();
        let crates_fut = async move {
            if !do_crates {
                return Vec::new();
            }
            let fut = async {
                let resp = c_crates
                    .get("https://crates.io/api/v1/crates")
                    .query(&[("q", term_c.as_str()), ("per_page", per_c.as_str())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                resp.json::<CratesResp>().await.ok()
            };
            tokio::time::timeout(Duration::from_millis(1_400), fut)
                .await
                .ok()
                .flatten()
                .map(|r| r.crates)
                .unwrap_or_default()
        };

        let c_npm = self.client.clone();
        let term_n = search_term.clone();
        let per_n = per;
        let npm_fut = async move {
            if !do_npm {
                return Vec::new();
            }
            let fut = async {
                let resp = c_npm
                    .get("https://registry.npmjs.org/-/v1/search")
                    .query(&[("text", term_n.as_str()), ("size", per_n.as_str())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                resp.json::<NpmResp>().await.ok()
            };
            tokio::time::timeout(Duration::from_millis(1_400), fut)
                .await
                .ok()
                .flatten()
                .map(|r| r.objects)
                .unwrap_or_default()
        };

        let c_pypi = self.client.clone();
        let pypi_slug = search_term
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .to_ascii_lowercase();
        let pypi_fut = async move {
            if !do_pypi || pypi_slug.len() < 2 {
                return None;
            }
            let url = format!("https://pypi.org/pypi/{pypi_slug}/json");
            let fut = async {
                let resp = c_pypi.get(&url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                resp.json::<PypiResp>().await.ok()
            };
            tokio::time::timeout(Duration::from_millis(900), fut)
                .await
                .ok()
                .flatten()
        };

        let (crates, npm_objs, pypi_opt) = tokio::join!(crates_fut, npm_fut, pypi_fut);

        let mut out = Vec::new();
        if let Some(p) = pypi_opt {
            let url = p
                .info
                .project_url
                .filter(|u| u.starts_with("http"))
                .unwrap_or_else(|| format!("https://pypi.org/project/{}/", p.info.name));
            let title = format!("{} v{} (PyPI)", p.info.name, p.info.version);
            let snippet = p
                .info
                .summary
                .unwrap_or_else(|| format!("Python package {}", p.info.name));
            out.push(RawHit::simple(url, title, snippet, None));
        }

        for c in crates {
            let url = format!("https://crates.io/crates/{}", c.name);
            let ver = c.newest_version.as_deref().unwrap_or("latest");
            let title = format!("{} v{} (crates.io)", c.name, ver);
            let desc = c.description.unwrap_or_default();
            let docs = c
                .documentation
                .as_deref()
                .map(|d| format!(" · docs: {d}"))
                .unwrap_or_default();
            let snippet = format!("{} ({} downloads{})", desc.trim(), c.downloads, docs);
            let published_at = c
                .updated_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            out.push(RawHit::simple(url, title, snippet, published_at));
        }

        for o in npm_objs {
            let p = o.package;
            let url = p
                .links
                .and_then(|l| l.npm)
                .filter(|u| u.starts_with("http"))
                .unwrap_or_else(|| format!("https://www.npmjs.com/package/{}", p.name));
            let title = format!("{} v{} (npm)", p.name, p.version);
            let snippet = p
                .description
                .unwrap_or_else(|| format!("npm package {}", p.name));
            let published_at = p
                .date
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            out.push(RawHit::simple(url, title, snippet, published_at));
        }

        out.truncate(q.limit);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_language_tokens_for_registry_lookup() {
        assert_eq!(strip_lang_words("rust crate tokio async"), "tokio async");
        assert_eq!(strip_lang_words("python pypi cryptography"), "cryptography");
    }
}
