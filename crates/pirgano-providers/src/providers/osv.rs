use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{PirganoError, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Official OSV.dev Open Source Vulnerability database API (`api.osv.dev/v1`).
/// Supports direct advisory lookup (`CVE-*`, `GHSA-*`, `RUSTSEC-*`, `PYSEC-*`)
/// and package+ecosystem vulnerability queries (`crates.io`, `PyPI`, `npm`, `Go`).
pub struct OsvProvider {
    client: Client,
}

impl OsvProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Debug, Serialize)]
struct OsvQueryReq<'a> {
    package: OsvPkg<'a>,
}

#[derive(Debug, Serialize)]
struct OsvPkg<'a> {
    name: &'a str,
    ecosystem: &'a str,
}

#[derive(Debug, Deserialize)]
struct OsvQueryResp {
    #[serde(default)]
    vulns: Vec<OsvVuln>,
}

#[derive(Debug, Deserialize)]
struct OsvVuln {
    id: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    details: String,
    #[serde(default)]
    modified: String,
    #[serde(default)]
    published: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    references: Vec<OsvRef>,
}

#[derive(Debug, Deserialize)]
struct OsvRef {
    #[serde(default)]
    url: String,
}

fn extract_vuln_id(query: &str) -> Option<String> {
    for tok in
        query.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']'))
    {
        let up = tok
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
            .to_ascii_uppercase();
        if (up.starts_with("CVE-")
            || up.starts_with("GHSA-")
            || up.starts_with("RUSTSEC-")
            || up.starts_with("PYSEC-")
            || up.starts_with("GO-"))
            && up.len() >= 10
        {
            return Some(up);
        }
    }
    None
}

fn extract_ecosystem_and_pkg(query: &str) -> Option<(&'static str, String)> {
    let lc = query.to_ascii_lowercase();
    let wants_vuln = [
        "cve",
        "vuln",
        "vulnerab",
        "advisory",
        "security",
        "seguridad",
        "exploit",
        "osv",
    ]
    .iter()
    .any(|k| lc.contains(k));
    if !wants_vuln {
        return None;
    }

    let ecosystem = if lc.contains("rust") || lc.contains("crate") || lc.contains("cargo") {
        "crates.io"
    } else if lc.contains("python") || lc.contains("pypi") || lc.contains("pip") {
        "PyPI"
    } else if lc.contains("npm")
        || lc.contains("node")
        || lc.contains("javascript")
        || lc.contains("typescript")
    {
        "npm"
    } else if lc.contains("golang") || lc.contains(" go ") {
        "Go"
    } else {
        return None;
    };

    const SKIP: &[&str] = &[
        "rust",
        "crate",
        "crates",
        "cargo",
        "python",
        "pypi",
        "pip",
        "npm",
        "node",
        "nodejs",
        "javascript",
        "typescript",
        "golang",
        "cve",
        "vuln",
        "vulnerability",
        "vulnerabilities",
        "vulnerabilidad",
        "advisory",
        "security",
        "seguridad",
        "exploit",
        "osv",
        "latest",
        "recent",
        "package",
        "library",
        "lib",
        "the",
        "and",
        "for",
        "with",
        "check",
    ];
    let pkg = lc
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '@')
        .find(|t| t.len() >= 2 && !SKIP.contains(t))?;
    Some((ecosystem, pkg.to_string()))
}

#[async_trait]
impl SearchProvider for OsvProvider {
    fn name(&self) -> &'static str {
        "osv"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);

        if let Some(vuln_id) = extract_vuln_id(&cleaned) {
            let url = format!("https://api.osv.dev/v1/vulns/{vuln_id}");
            let resp =
                tokio::time::timeout(Duration::from_millis(1_400), self.client.get(&url).send())
                    .await
                    .map_err(|_| PirganoError::Provider {
                        provider: "osv".into(),
                        message: "timeout".into(),
                    })?
                    .map_err(|e| PirganoError::Provider {
                        provider: "osv".into(),
                        message: e.to_string(),
                    })?;
            if resp.status().as_u16() == 404 {
                return Ok(Vec::new());
            }
            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "osv".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let vuln: OsvVuln = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: "osv".into(),
                message: format!("decode: {e}"),
            })?;
            return Ok(vec![map_vuln(vuln)]);
        }

        let Some((ecosystem, pkg)) = extract_ecosystem_and_pkg(&cleaned) else {
            return Ok(Vec::new());
        };

        let body = OsvQueryReq {
            package: OsvPkg {
                name: &pkg,
                ecosystem,
            },
        };
        let resp = tokio::time::timeout(
            Duration::from_millis(1_500),
            self.client
                .post("https://api.osv.dev/v1/query")
                .json(&body)
                .send(),
        )
        .await
        .map_err(|_| PirganoError::Provider {
            provider: "osv".into(),
            message: "timeout".into(),
        })?
        .map_err(|e| PirganoError::Provider {
            provider: "osv".into(),
            message: e.to_string(),
        })?;

        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let parsed: OsvQueryResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "osv".into(),
            message: format!("decode: {e}"),
        })?;

        let mut vulns = parsed.vulns;
        vulns.sort_by(|a, b| b.modified.cmp(&a.modified));
        Ok(vulns.into_iter().take(q.limit).map(map_vuln).collect())
    }
}

fn map_vuln(v: OsvVuln) -> RawHit {
    let url = format!("https://osv.dev/vulnerability/{}", v.id);
    let aliases = if v.aliases.is_empty() {
        String::new()
    } else {
        format!(" ({})", v.aliases.join(", "))
    };
    let title = if v.summary.trim().is_empty() {
        format!("{}{}", v.id, aliases)
    } else {
        format!("{}{}: {}", v.id, aliases, v.summary.trim())
    };
    let ref_hint = v
        .references
        .iter()
        .find(|r| r.url.starts_with("http"))
        .map(|r| format!(" · ref: {}", r.url))
        .unwrap_or_default();
    let details = v.details.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet = format!(
        "{}{}",
        details.chars().take(300).collect::<String>(),
        ref_hint
    );
    let date_str = if !v.published.is_empty() {
        &v.published
    } else {
        &v.modified
    };
    let published_at = DateTime::parse_from_rfc3339(date_str)
        .ok()
        .map(|dt| dt.with_timezone(&Utc));
    RawHit::simple(url, title, snippet, published_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_cve_and_ecosystem_pkg() {
        assert_eq!(
            extract_vuln_id("details on CVE-2024-3094 xz"),
            Some("CVE-2024-3094".into())
        );
        assert_eq!(
            extract_ecosystem_and_pkg("rust tokio vulnerability"),
            Some(("crates.io", "tokio".into()))
        );
        assert_eq!(extract_ecosystem_and_pkg("best tapas in madrid"), None);
    }
}
