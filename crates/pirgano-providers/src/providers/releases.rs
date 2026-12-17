//! Release lines from the endoflife.date public catalogue. Only a fixed product
//! identifier goes on the wire. The catalogue is a secondary source.
use super::{ProviderQuery, RawHit, SearchProvider, budget::RequestBudget};
use crate::engine::fold_basic;
use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use pirgano_core::{PirganoError, Result};
use pirgano_fetch::CacheStore;
use reqwest::Client;
use serde::Deserialize;

const MAX_BYTES: usize = 512 * 1024;
const CACHE_SECS: u64 = 6 * 3600;

pub(crate) struct Releases {
    client: Client,
    cache: CacheStore,
    budget: RequestBudget,
}

impl Releases {
    pub fn new(client: Client, cache: CacheStore) -> Self {
        Self {
            client,
            cache,
            budget: RequestBudget::new("releases"),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Intent<'a> {
    product: &'static str,
    lts: bool,
    version: Option<&'a str>,
}

// Avoid unconstrained lookups of ambiguous terms or user-provided paths.
fn product(word: &str) -> Option<&'static str> {
    Some(match word {
        "python3" => "python",
        "k8s" => "kubernetes",
        "node.js" => "nodejs",
        "postgres" => "postgresql",
        "docker" => "docker-engine",
        "golang" => "go",
        "reactjs" | "react.js" => "react",
        "next.js" => "nextjs",
        "vue.js" | "vuejs" => "vue",
        "rails" => "rails",
        ".net" => "dotnet",
        "httpd" => "apache-http-server",
        "kafka" => "apache-kafka",
        "tomcat" => "tomcat",
        _ => {
            return [
                "android",
                "angular",
                "ansible",
                "bun",
                "centos",
                "chrome",
                "debian",
                "deno",
                "django",
                "docker-engine",
                "dotnet",
                "duckdb",
                "elasticsearch",
                "electron",
                "elixir",
                "erlang",
                "eslint",
                "fedora",
                "ffmpeg",
                "firefox",
                "freebsd",
                "git",
                "gitlab",
                "gradle",
                "grafana",
                "ios",
                "jenkins",
                "jquery",
                "kotlin",
                "kubernetes",
                "laravel",
                "linux",
                "lua",
                "macos",
                "mariadb",
                "mongodb",
                "mysql",
                "neo4j",
                "nextjs",
                "nginx",
                "nodejs",
                "numpy",
                "openssl",
                "openwrt",
                "perl",
                "php",
                "podman",
                "postgresql",
                "powershell",
                "prometheus",
                "python",
                "rabbitmq",
                "react",
                "redis",
                "rhel",
                "ruby",
                "rust",
                "scala",
                "sqlite",
                "svelte",
                "symfony",
                "terraform",
                "ubuntu",
                "vue",
                "windows",
                "wordpress",
            ]
            .into_iter()
            .find(|p| word == *p);
        }
    })
}

fn intent(query: &str) -> Option<Intent<'_>> {
    if query.contains(['"', ':', '/', '|', '=', '*']) {
        return None;
    }
    let mut selected = None;
    let mut version = None;
    let mut lts = false;
    let mut release = false;
    let mut support = false;
    let mut end = false;
    for raw in query.split_whitespace() {
        if raw.starts_with(['-', '+']) || matches!(raw, "OR" | "NOT") {
            return None;
        }
        let word = raw
            .trim_matches(['¿', '?', '!', ',', '(', ')'])
            .trim_end_matches('.');
        let token = fold_basic(word);
        match token.as_str() {
            "lts" => lts = true,
            "release" | "releases" | "version" | "versions" | "versiones" | "lanzamiento"
            | "lanzamientos" | "eol" | "lifecycle" | "codename" => release = true,
            "support" | "soporte" | "life" | "vida" => support = true,
            "end" | "fin" | "final" | "termina" | "ends" => end = true,
            // A public lifecycle catalogue cannot determine a locally
            // installed version or diagnose an upgrade.
            "installed" | "instalada" | "instalado" | "local" | "instalar" | "tengo"
            | "running" | "downgrade" | "upgrade" | "comprobar" | "averiguar" | "check"
            | "print" | "detect" | "display" | "ver" | "mostrar" => return None,
            // The catalogue is not a source for pre-release builds.
            "nightly" | "beta" | "alpha" | "rc" | "canary" | "preview" => return None,
            _ => {}
        }
        if let Some(p) = product(&token) {
            if selected.is_some_and(|s| s != p) {
                return None;
            }
            selected = Some(p);
        }
        let digits = word.trim_start_matches(['v', 'V']);
        if !digits.is_empty()
            && digits.len() < 32
            && digits
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            && !(digits.len() == 4 && digits.starts_with("20"))
        {
            if version.is_some() {
                return None;
            }
            version = Some(digits);
        }
    }
    if !(release || lts || support && (end || version.is_some())) {
        return None;
    }
    Some(Intent {
        product: selected?,
        lts,
        version,
    })
}

pub(crate) fn relevant(query: &str) -> bool {
    intent(query).is_some()
}

#[derive(Deserialize)]
struct Catalog {
    result: Product,
}
#[derive(Deserialize)]
struct Product {
    name: String,
    label: String,
    releases: Vec<Line>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    name: String,
    codename: Option<String>,
    release_date: Option<NaiveDate>,
    is_lts: Option<bool>,
    is_eol: Option<bool>,
    eol_from: Option<NaiveDate>,
    latest: Option<Patch>,
}

#[derive(Deserialize)]
struct Patch {
    name: String,
    date: Option<NaiveDate>,
}

fn invalid() -> PirganoError {
    PirganoError::Provider {
        provider: "releases".into(),
        message: "invalid or oversized product catalogue".into(),
    }
}

fn read(data: &[u8], slug: &str) -> Result<Product> {
    if data.len() > MAX_BYTES {
        return Err(invalid());
    }
    let p = serde_json::from_slice::<Catalog>(data)
        .map_err(|_| invalid())?
        .result;
    if p.name != slug || p.label.trim().is_empty() || p.label.len() > 128 || p.releases.is_empty() {
        return Err(invalid());
    }
    Ok(p)
}

fn hit(p: &Product, request: &Intent<'_>, today: NaiveDate) -> Option<RawHit> {
    let (date, line) = p
        .releases
        .iter()
        .filter_map(|line| {
            let date = line.release_date?;
            if date > today
                || (request.lts && line.is_lts != Some(true))
                || line.name.is_empty()
                || line.name.len() > 64
            {
                return None;
            }
            if let Some(version) = request.version
                && !(line.name == version
                    || line
                        .name
                        .strip_prefix(version)
                        .is_some_and(|s| s.starts_with('.'))
                    || line.latest.as_ref().is_some_and(|v| v.name == version))
            {
                return None;
            }
            Some((date, line))
        })
        .max_by_key(|(date, _)| *date)?;
    let patch = line.latest.as_ref().filter(|v| {
        !v.name.is_empty() && v.name.len() <= 64 && v.date.is_none_or(|d| d >= date && d <= today)
    });
    let version = patch.map_or(line.name.as_str(), |v| v.name.as_str());
    let mut title = format!("{} {}", p.label, version);
    if line.is_lts == Some(true) {
        title.push_str(" LTS");
    }
    if let Some(name) = &line.codename
        && !name.is_empty()
        && name.len() <= 128
    {
        title.push_str(&format!(" ({name})"));
    }
    // Distinguish the series selection from the latest patch within it.
    // The catalogue can lag upstream and does not attest channel stability.
    let scope = match (request.version, request.lts) {
        (Some(_), true) => "matching LTS series",
        (Some(_), false) => "matching series",
        (None, true) => "newest LTS series in catalogue by release date",
        (None, false) => "newest series in catalogue by release date",
    };
    let mut snippet = format!(
        "endoflife.date · {} {} · {scope} · released {date}",
        p.label, line.name
    );
    if let Some(patch) = patch {
        snippet.push_str(&format!(" · latest in this series {version}"));
        if let Some(d) = patch.date {
            snippet.push_str(&format!(" ({d})"));
        }
    }
    if let Some(end) = line.eol_from {
        snippet.push_str(&format!(" · end of life {end}"));
    } else if line.is_eol == Some(true) {
        snippet.push_str(" · end of life");
    }
    // A series date is not a publication date for a patch with an unknown date.
    let published = patch
        .map_or(Some(date), |v| v.date)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc());
    Some(RawHit::simple(
        format!("https://endoflife.date/{}", request.product),
        title,
        snippet,
        published,
    ))
}

#[async_trait]
impl SearchProvider for Releases {
    fn name(&self) -> &'static str {
        "releases"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(request) = intent(&q.query).filter(|_| q.limit > 0) else {
            return Ok(vec![]);
        };
        let slug = request.product;
        let key = format!("releases:v1:{slug}");
        let cached = self
            .cache
            .get_kv(&key)
            .await
            .and_then(|data| read(data.as_bytes(), slug).ok());
        let product = if let Some(value) = cached {
            value
        } else {
            let url = format!("https://endoflife.date/api/v1/products/{slug}");
            let response = self.budget.send(self.client.get(&url), true).await?;
            if response.url().as_str() != url {
                return Err(invalid());
            }
            let data = self.budget.body(response, MAX_BYTES).await?;
            let product = read(&data, slug)?;
            self.cache
                .put_kv(
                    &key,
                    std::str::from_utf8(&data).map_err(|_| invalid())?,
                    CACHE_SECS,
                )
                .await;
            product
        };
        Ok(hit(&product, &request, Utc::now().date_naive())
            .into_iter()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &[u8] = br#"{"result":{"name":"nodejs","label":"Node.js","releases":[
      {"name":"1","isLts":true,"releaseDate":"2024-01-01","latest":{"date":"2026-03-01","name":"1.0.4"}},
      {"name":"3","isLts":false,"releaseDate":"2026-01-01","latest":{"date":"2026-02-01","name":"3.1.1"}},
      {"name":"2","isLts":true,"releaseDate":"2025-01-01","codename":"Green","latest":{"date":"2026-01-01","name":"2.2.0"}},
      {"name":"4","releaseDate":"2027-01-01"}
    ]}}"#;

    #[test]
    fn scoped_and_bilingual() {
        for (q, p) in [
            ("última versión estable de Ruby", "ruby"),
            ("when does K8s 1.24 support end?", "kubernetes"),
            ("Node.js LTS", "nodejs"),
            ("fin de soporte de Postgres 15", "postgresql"),
            ("newest Firefox release", "firefox"),
        ] {
            assert_eq!(intent(q).unwrap().product, p);
        }
        for q in [
            "next train",
            "renew a passport",
            "kubernetes and rust versions",
            "latest version site:foo",
            "python3 nightly release",
            "latest release -ruby",
            "Python iterator",
            "git deshacer el ultimo commit",
            "latest news about React",
            "current Python process",
            "Python 3.11 syntax",
            "how to check my installed Java version",
            "¿cómo ver la versión de Python?",
            "qué versión de node tengo",
        ] {
            assert!(!relevant(q), "{q}");
        }
    }

    #[test]
    fn selects_released_line_by_cycle_not_patch_date() {
        let p = read(SAMPLE, "nodejs").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        let select = |q| hit(&p, &intent(q).unwrap(), today);
        let all = select("latest node.js release").unwrap();
        assert_eq!(all.title, "Node.js 3.1.1");
        assert_eq!(all.url, "https://endoflife.date/nodejs");
        assert_eq!(
            select("Node.js LTS").unwrap().title,
            "Node.js 2.2.0 LTS (Green)"
        );
        assert_eq!(select("Node.js 1 EOL").unwrap().title, "Node.js 1.0.4 LTS");
        assert!(select("Node.js 12 EOL").is_none());
        assert!(select("Node.js 3 LTS").is_none());
        assert!(read(SAMPLE, "python").is_err());
        assert!(read(&[], "nodejs").is_err());
        assert!(read(&vec![0; MAX_BYTES + 1], "nodejs").is_err());
    }

    #[test]
    fn snippets_distinguish_catalogue_scope_from_patch_recency() {
        let p = read(SAMPLE, "nodejs").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        let select = |q| hit(&p, &intent(q).unwrap(), today).unwrap().snippet;
        let newest = select("latest stable Node.js release");
        assert!(newest.contains("newest series in catalogue by release date"));
        assert!(newest.contains("latest in this series 3.1.1 (2026-02-01)"));
        assert!(!newest.contains("stable"));
        let lts = select("Node.js LTS");
        assert!(lts.contains("newest LTS series in catalogue by release date"));
        assert!(lts.contains("latest in this series 2.2.0"));
        for q in ["Node.js 1 EOL", "Node.js 1 LTS", "Node.js 1.0.4 support"] {
            let pinned = select(q);
            assert!(pinned.contains("matching"));
            assert!(!pinned.contains("newest"));
            assert!(pinned.contains("released 2024-01-01"));
            assert!(pinned.contains("1.0.4 (2026-03-01)"));
        }
    }
}
