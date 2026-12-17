use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_focus::localize_technical_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::config::StackExchangeConfig;
use pirgano_core::{PirganoError, Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

// Immutable safe filter from /2.3/filters/create (base=none). Only request
// the wrapper, question, answer and credit fields consumed by this provider.
// The API joins question.answers in search/advanced, avoiding a second request.
const THREAD_FILTER: &str = "!aCuEz*Ed24BRLnBJyUhH**Za_OaB8AfFA9K-(A0IJ1";

/// One search per request, including answers when available.
pub struct StackExchangeProvider {
    client: Client,
    cfg: StackExchangeConfig,
    // The provider is already shared in an Arc by the engine.
    quota_until: Mutex<Option<Instant>>,
    backoff_until: Mutex<Option<Instant>>,
}

impl StackExchangeProvider {
    pub fn new(client: Client, cfg: StackExchangeConfig) -> Self {
        Self {
            client,
            cfg,
            quota_until: Mutex::new(None),
            backoff_until: Mutex::new(None),
        }
    }

    fn paced(&self, reason: &str) -> PirganoError {
        PirganoError::Provider {
            provider: "stackexchange".into(),
            message: format!("paced: {reason}"),
        }
    }

    fn ensure_available(&self) -> Result<()> {
        self.available_at(Instant::now())
    }

    fn observe_quota(&self, remaining: u32) {
        // A daily limit is temporary. Do not rely on a particular UTC reset
        // hour, or let a concurrent, older response reopen the gate.
        if remaining <= 5
            && let Ok(mut next) = self.quota_until.lock()
        {
            *next = Some(Instant::now() + Duration::from_secs(86_400));
        }
    }

    fn available_at(&self, now: Instant) -> Result<()> {
        if self
            .quota_until
            .lock()
            .is_ok_and(|at| at.is_some_and(|t| t > now))
        {
            return Err(self.paced("daily Stack Exchange quota nearly exhausted"));
        }
        if let Ok(mut until) = self.backoff_until.lock()
            && let Some(at) = *until
        {
            if now < at {
                return Err(self.paced("Stack Exchange backoff active"));
            }
            *until = None;
        }
        Ok(())
    }

    fn set_backoff(&self, wait: Duration) {
        if wait.is_zero() {
            return;
        }
        let wait = wait.min(Duration::from_secs(86_400));
        let target = Instant::now() + wait;
        if let Ok(mut until) = self.backoff_until.lock() {
            let current = *until;
            *until = Some(match current {
                Some(old) if old > target => old,
                _ => target,
            });
        }
    }

    fn set_backoff_secs(&self, secs: u64) {
        if secs > 0 {
            self.set_backoff(Duration::from_secs(secs));
        }
    }
}

#[derive(Deserialize)]
struct SeResp {
    #[serde(default)]
    items: Vec<SeItem>,
    #[serde(default)]
    quota_remaining: Option<u32>,
    #[serde(default)]
    backoff: Option<u64>,
    error_name: Option<String>,
}

#[derive(Deserialize)]
struct SeItem {
    question_id: Option<u64>,
    #[serde(default)]
    answers: Vec<SeAnswer>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    score: i64,
    #[serde(default)]
    answer_count: u64,
    #[serde(default)]
    is_answered: bool,
    #[serde(default)]
    accepted_answer_id: Option<u64>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    last_activity_date: Option<i64>,
    #[serde(default)]
    creation_date: Option<i64>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    excerpt: Option<String>,
}

#[derive(Deserialize)]
struct SeAnswer {
    answer_id: u64,
    question_id: u64,
    #[serde(default)]
    is_accepted: bool,
    #[serde(default)]
    score: i64,
    creation_date: Option<i64>,
    body: Option<String>,
    owner: Option<SeAuthor>,
    content_license: Option<String>,
}

#[derive(Deserialize)]
struct SeAuthor {
    display_name: Option<String>,
}

fn answer_hit(item: &SeItem, url: &Url, query: &str) -> Option<RawHit> {
    let question_id = item.question_id.filter(|id| *id != 0)?;
    let mut path = url.path_segments()?;
    if !matches!(path.next(), Some("questions" | "q"))
        || path.next()?.parse::<u64>().ok()? != question_id
    {
        return None;
    }
    let mut choices: Vec<_> = item
        .answers
        .iter()
        .filter(|a| {
            a.question_id == question_id
                && a.answer_id != 0
                && (a.is_accepted || a.score > 0)
                && a.score >= 0
                && item
                    .accepted_answer_id
                    .is_none_or(|id| (id == a.answer_id) == a.is_accepted)
        })
        .collect();
    choices.sort_by_key(|a| std::cmp::Reverse((a.is_accepted, a.score)));
    for answer in choices {
        let Some(body) = &answer.body else { continue };
        let text = html_to_text(body);
        if text.is_empty() {
            continue;
        }
        let Some(author) = answer
            .owner
            .as_ref()
            .and_then(|owner| owner.display_name.as_deref())
        else {
            continue;
        };
        let name = decode_html_entities(author)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let Some(license) = answer.content_license.as_deref() else {
            continue;
        };
        if name.is_empty()
            || name.chars().count() > 80
            || !matches!(license, "CC BY-SA 2.5" | "CC BY-SA 3.0" | "CC BY-SA 4.0")
        {
            continue;
        }
        let label = if answer.is_accepted {
            "Accepted answer"
        } else {
            "Answer"
        };
        // Keep credit inside the 300-character lite MCP budget.
        let prefix = format!("{label} · {name} · {license} · ");
        let excerpt = crate::excerpt(&text, query, 299 - prefix.chars().count());
        return Some(RawHit {
            url: format!("https://{}/a/{}", url.host_str()?, answer.answer_id),
            title: decode_html_entities(item.title.trim()),
            snippet: format!("{prefix}{excerpt}"),
            published_at: answer
                .creation_date
                .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0)),
            social: None,
            place: None,
        });
    }
    None
}

#[async_trait]
impl SearchProvider for StackExchangeProvider {
    fn name(&self) -> &'static str {
        "stackexchange"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        self.ensure_available()?;

        let site = select_stackexchange_site(q.category, &q.query);
        let query = if matches!(site, "travel" | "outdoors" | "expatriates" | "cooking") {
            q.query.clone()
        } else {
            localize_technical_query(&q.query)
        };
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let params = search_params(&query, site, q.limit, self.cfg.api_key.as_deref());

        let resp = self
            .client
            .get("https://api.stackexchange.com/2.3/search/advanced")
            .query(&params)
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "stackexchange".into(),
                message: if e.is_timeout() {
                    "timeout".into()
                } else {
                    "network error".into()
                },
            })?;

        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| pirgano_fetch::fetcher::retry_after_duration(v, Utc::now()));

        // Honor a throttle even if the body is truncated or unreadable.
        if let Some(wait) = retry_delay(status.as_u16(), retry_after, None) {
            self.set_backoff(wait);
        }
        // A question body can contain large code listings. Bound decoded
        // bytes even when no Content-Length is available.
        let mut resp = resp;
        let mut data = Vec::new();
        let invalid = || PirganoError::Provider {
            provider: "stackexchange".into(),
            message: "invalid question response".into(),
        };
        while let Some(chunk) = resp.chunk().await.map_err(|_| invalid())? {
            if data.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
                return Err(PirganoError::Provider {
                    provider: "stackexchange".into(),
                    message: "question response exceeds 2 MiB".into(),
                });
            }
            data.extend_from_slice(&chunk);
        }
        let parsed = serde_json::from_slice::<SeResp>(&data).ok();

        if let Some(rem) = parsed.as_ref().and_then(|b| b.quota_remaining) {
            self.observe_quota(rem);
        }
        if let Some(wait) = retry_delay(status.as_u16(), retry_after, parsed.as_ref()) {
            self.set_backoff(wait);
            return Err(PirganoError::Provider {
                provider: "stackexchange".into(),
                message: format!("paced: HTTP {status}"),
            });
        }
        if !status.is_success() {
            return Err(PirganoError::Provider {
                provider: "stackexchange".into(),
                message: format!("HTTP {status}"),
            });
        }
        let body = parsed.ok_or_else(invalid)?;
        if let Some(secs) = body.backoff {
            self.set_backoff_secs(secs);
        }

        Ok(map_items(body, site, &query, q.limit))
    }
}

// HTTP 400 also covers bad parameters. Only pause unrelated questions
// when the server indicates throttling or a temporary outage.
fn retry_delay(status: u16, header: Option<Duration>, body: Option<&SeResp>) -> Option<Duration> {
    if !matches!(status, 400 | 429 | 502 | 503) {
        return None;
    }
    let delay = header
        .max(body.and_then(|b| b.backoff).map(Duration::from_secs))
        .filter(|duration| !duration.is_zero());
    if delay.is_some() {
        return delay;
    }
    let throttle = body.and_then(|b| b.error_name.as_deref()) == Some("throttle_violation");
    (matches!(status, 429 | 503) || throttle).then_some(Duration::from_secs(30))
}

fn search_params(
    query: &str,
    site: &str,
    limit: usize,
    key: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut params: Vec<(&'static str, String)> = vec![
        ("order", "desc".into()),
        ("sort", "relevance".into()),
        ("q", query.into()),
        ("site", site.into()),
        ("pagesize", limit.clamp(1, 8).to_string()),
        ("filter", THREAD_FILTER.into()),
    ];
    if let Some(key) = key.map(str::trim).filter(|k| !k.is_empty()) {
        params.push(("key", key.to_string()));
    }
    params
}

fn site_host(site: &str) -> String {
    match site {
        "stackoverflow" => "stackoverflow.com".into(),
        "superuser" => "superuser.com".into(),
        "askubuntu" => "askubuntu.com".into(),
        "serverfault" => "serverfault.com".into(),
        _ => format!("{site}.stackexchange.com"),
    }
}

fn map_items(resp: SeResp, site: &str, query: &str, limit: usize) -> Vec<RawHit> {
    let host = site_host(site);
    let mut hits = Vec::new();
    for item in resp.items {
        let link = item.link.trim();
        let Ok(parsed) = Url::parse(link) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str() != Some(&host)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.port().is_some()
        {
            continue;
        }
        if let Some(hit) = answer_hit(&item, &parsed, query) {
            hits.push(hit);
            if hits.len() >= limit.clamp(1, 8) {
                break;
            }
            continue;
        }
        let accepted = if item.accepted_answer_id.is_some() {
            " (accepted)"
        } else if item.is_answered {
            " (answered)"
        } else {
            ""
        };
        let mut meta = vec![
            format!("Site: {host}"),
            format!("Score: {}", item.score),
            format!("Answers: {}{accepted}", item.answer_count),
        ];
        if !item.tags.is_empty() {
            meta.push(format!("Tags: {}", item.tags.join(", ")));
        }
        let meta = meta.join(" | ");
        let body = item.body.as_deref().or(item.excerpt.as_deref());
        let text = body.map(html_to_text).unwrap_or_default();
        let snippet = if text.is_empty() {
            meta
        } else {
            format!("Question · {} | {meta}", crate::excerpt(&text, query, 270))
        };
        let published_at = item
            .last_activity_date
            .or(item.creation_date)
            .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0));
        hits.push(RawHit {
            url: item.link,
            title: decode_html_entities(item.title.trim()),
            snippet,
            published_at,
            social: None,
            place: None,
        });
        if hits.len() >= limit.clamp(1, 8) {
            break;
        }
    }
    hits
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let decoded = after
            .as_bytes()
            .iter()
            .take(11)
            .position(|&b| b == b';')
            .and_then(|end| {
                if end > 10 {
                    return None;
                }
                let entity = &after[..end];
                let value = match entity {
                    "amp" => "&".to_string(),
                    "quot" => "\"".to_string(),
                    "apos" | "#39" => "'".to_string(),
                    "lt" => "<".to_string(),
                    "gt" => ">".to_string(),
                    "nbsp" => " ".to_string(),
                    "hellip" => "…".to_string(),
                    "mdash" => "—".to_string(),
                    "ndash" => "–".to_string(),
                    "rsquo" => "’".to_string(),
                    "lsquo" => "‘".to_string(),
                    "ldquo" => "“".to_string(),
                    "rdquo" => "”".to_string(),
                    _ => decode_numeric_entity(entity)?,
                };
                Some((end, value))
            });
        if let Some((end, value)) = decoded {
            out.push_str(&value);
            rest = &after[end + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn decode_numeric_entity(entity: &str) -> Option<String> {
    let digits = entity.strip_prefix('#')?;
    let code = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse::<u32>().ok()?
    };
    char::from_u32(code).map(|c| c.to_string())
}

fn html_to_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len().min(2048));
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in html.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let trimmed = tag.trim();
                let name = trimmed
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match name.as_str() {
                    "p" | "div" | "br" | "li" | "ul" | "ol" | "tr" | "table" | "pre"
                    | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" => {
                        text.push('\n');
                    }
                    _ => text.push(' '),
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag.clear();
        } else {
            text.push(ch);
        }
    }
    let decoded = decode_html_entities(&text);
    let mut lines = Vec::new();
    for line in decoded.lines() {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    }
    lines.join("\n")
}

fn word_haystack(query: &str) -> String {
    let folded = crate::engine::fold_basic(query);
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn phrase_in(haystack: &str, phrase: &str) -> bool {
    if haystack.is_empty() || phrase.is_empty() {
        return false;
    }
    format!(" {haystack} ").contains(&format!(" {phrase} "))
}

fn select_stackexchange_site(category: SearchCategory, query: &str) -> &'static str {
    let raw = word_haystack(query);
    let localized = localize_technical_query(query);
    let localized_hay = word_haystack(&localized);
    let has = |hints: &[&str]| {
        hints
            .iter()
            .any(|hint| phrase_in(&raw, hint) || phrase_in(&localized_hay, hint))
    };
    let travel = |has: &dyn Fn(&[&str]) -> bool| {
        if has(OUTDOORS_HINTS) {
            Some("outdoors")
        } else if has(EXPAT_HINTS) {
            Some("expatriates")
        } else if has(COOKING_HINTS) {
            Some("cooking")
        } else {
            None
        }
    };
    let tech = |has: &dyn Fn(&[&str]) -> bool| {
        if has(SECURITY_HINTS) {
            Some("security")
        } else if has(DBA_HINTS) {
            Some("dba")
        } else if has(UBUNTU_HINTS) {
            Some("askubuntu")
        } else if has(SUPERUSER_HINTS) {
            Some("superuser")
        } else {
            None
        }
    };
    match category {
        SearchCategory::Tech => tech(&has).unwrap_or("stackoverflow"),
        SearchCategory::Travel | SearchCategory::Places => travel(&has).unwrap_or("travel"),
        _ => travel(&has)
            .or_else(|| tech(&has))
            .unwrap_or("stackoverflow"),
    }
}

const OUTDOORS_HINTS: &[&str] = &[
    "hike",
    "hikes",
    "hiking",
    "hiker",
    "trail",
    "trails",
    "senderismo",
    "sendero",
    "senderos",
    "mountain",
    "mountains",
    "montana",
    "montanas",
    "cumbre",
    "summit",
    "camping",
    "campar",
    "acampada",
    "trek",
    "trekking",
    "climbing",
    "escalada",
    "escalar",
    "backpack",
    "backpacking",
    "mochila",
    "mochilero",
    "outdoor",
    "outdoors",
    "aire libre",
    "national park",
    "parque nacional",
];

const EXPAT_HINTS: &[&str] = &[
    "visa",
    "visado",
    "residency",
    "residencia",
    "expat",
    "expats",
    "expatriate",
    "expatriates",
    "moving to",
    "living in",
    "emigrar",
    "emigracion",
    "mudarse",
    "relocation",
    "reubicacion",
    "permiso de residencia",
    "permiso de trabajo",
    "work permit",
    "ciudadania",
];

const COOKING_HINTS: &[&str] = &[
    "recipe",
    "recipes",
    "receta",
    "recetas",
    "cooking",
    "cocinar",
    "roast",
    "asado",
    "asar",
    "espresso extraction",
    "sourdough",
    "masa madre",
    "ferment",
    "fermentar",
    "baking",
    "hornear",
    "panaderia",
    "postre",
    "postres",
];

const SECURITY_HINTS: &[&str] = &[
    "owasp",
    "argon2",
    "argon2id",
    "bcrypt",
    "scrypt",
    "password hashing",
    "hash passwords",
    "password security",
    "password storage",
    "vulnerability",
    "vulnerabilities",
    "vulnerabilidad",
    "vulnerabilidades",
    "xss",
    "csrf",
    "sql injection",
    "inyeccion sql",
    "cross site",
    "encryption",
    "cifrado",
    "cybersecurity",
    "ciberseguridad",
    "seguridad informatica",
    "pentest",
    "penetration test",
    "exploit",
    "malware",
    "phishing",
];

const DBA_HINTS: &[&str] = &[
    "sql",
    "postgres",
    "postgresql",
    "mysql",
    "mariadb",
    "sqlite",
    "sql server",
    "mongodb",
    "database",
    "databases",
    "dbms",
    "base de datos",
    "bases de datos",
    "journal mode",
    "create index",
    "indice",
    "indices",
    "query plan",
    "query optimization",
    "explain analyze",
    "foreign key",
    "primary key",
    "stored procedure",
    "replication",
    "tablespace",
];

const UBUNTU_HINTS: &[&str] = &[
    "ubuntu",
    "apt get",
    "apt install",
    "snap package",
    "launchpad",
];

const SUPERUSER_HINTS: &[&str] = &[
    "linux",
    "systemd",
    "debian",
    "arch linux",
    "ssh",
    "nginx",
    "iptables",
    "bash",
    "tmux",
    "shell",
    "cron",
    "kernel",
    "docker",
    "unix",
    "filesystem",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_basic_html_entities() {
        assert_eq!(
            decode_html_entities("Rust &amp; tokio &#39;timeout&#39; &lt;T&gt;"),
            "Rust & tokio 'timeout' <T>"
        );
        assert_eq!(decode_html_entities("&#x27;x&#x27; &nbsp; ok"), "'x'   ok");
    }

    #[test]
    fn translates_technical_queries_and_preserves_identifiers() {
        let asyncio = localize_technical_query(
            "python asyncio ejecutar tareas en paralelo y recoger resultados",
        );
        assert_eq!(asyncio, "python asyncio run tasks parallel collect results");

        let docker = localize_technical_query(
            "docker compose esperar a que la base de datos este lista antes de arrancar",
        );
        assert_eq!(docker, "docker compose wait database ready before start");

        let rust = localize_technical_query("rust HashMap entry insertar si no existe");
        assert_eq!(rust, "rust HashMap entry insert if not exists");

        let git = localize_technical_query("git deshacer el ultimo commit sin perder cambios");
        assert_eq!(git, "git undo last commit without losing changes");

        let bash = localize_technical_query("bash set -euo pipefail meaning");
        assert!(bash.contains("bash"));
        assert!(bash.contains("-euo"));
        assert!(bash.contains("pipefail"));

        let flags = localize_technical_query("curl --location C++ F# 2.0");
        assert!(flags.contains("--location"));
        assert!(flags.contains("C++"));
        assert!(flags.contains("F#"));
        assert!(flags.contains("2.0"));
    }

    #[test]
    fn empty_or_filler_only_queries_are_skipped_offline() {
        assert_eq!(localize_technical_query("que es el para de la"), "");
    }

    #[test]
    fn selects_site_by_whole_words_and_category() {
        assert_eq!(
            select_stackexchange_site(
                SearchCategory::Tech,
                "PostgreSQL create index without locking table"
            ),
            "dba"
        );
        assert_eq!(
            select_stackexchange_site(
                SearchCategory::Tech,
                "PostgreSQL crear indice sin bloquear la tabla"
            ),
            "dba"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Auto, "SQLite enable WAL journal mode"),
            "dba"
        );
        assert_eq!(
            select_stackexchange_site(
                SearchCategory::Auto,
                "OWASP recommended password hashing algorithm"
            ),
            "security"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Auto, "bash set -euo pipefail meaning"),
            "superuser"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Auto, "ubuntu apt install package"),
            "askubuntu"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Tech, "visual regression testing"),
            "stackoverflow"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Travel, "hiking trails in the Alps"),
            "outdoors"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Travel, "living in Japan visa"),
            "expatriates"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Travel, "sourdough recipe"),
            "cooking"
        );
        assert_eq!(
            select_stackexchange_site(SearchCategory::Travel, "weekend city break"),
            "travel"
        );
    }

    #[test]
    fn maps_body_excerpt_and_official_source_metadata() {
        let resp: SeResp = serde_json::from_str(
            r#"{
              "items": [{
                "title": "Rust &amp; HashMap entry API",
                "link": "https://stackoverflow.com/questions/1/rust-hashmap-entry",
                "score": 42,
                "answer_count": 3,
                "is_answered": true,
                "accepted_answer_id": 7,
                "tags": ["rust", "hashmap"],
                "last_activity_date": 1700000000,
                "body": "<p>Use <code>entry.or_insert()</code> to insert if missing.</p><p>Other text</p>"
              }, {
                "title": "Bad link",
                "link": "javascript:alert(1)"
              }, {
                "title": "External host",
                "link": "https://stackoverflow.com.evil.example/q/2"
              }],
              "quota_remaining": 299,
              "backoff": 0
            }"#,
        )
        .unwrap();
        let hits = map_items(resp, "stackoverflow", "rust hashmap entry insert", 8);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Rust & HashMap entry API");
        assert!(hits[0].snippet.contains("or_insert"));
        assert!(hits[0].snippet.contains("Site: stackoverflow.com"));
        assert!(hits[0].snippet.contains("Answers: 3 (accepted)"));
        assert!(hits[0].snippet.contains("Tags: rust, hashmap"));
        assert!(hits[0].published_at.is_some());
    }

    #[test]
    fn prioritizes_credited_answers_bound_to_the_same_question() {
        let mut item = serde_json::json!({
            "question_id": 45, "accepted_answer_id": 52,
            "title": "How do I preserve paths?",
            "link": "https://stackoverflow.com/questions/45/preserve-paths",
            "body":"<p>Question content</p>",
            "answers":[
                {"question_id":46,"answer_id":53,"score":999,"body":"Wrong post", "owner":{"display_name":"Other"},"content_license":"CC BY-SA 4.0"},
                {"question_id":45,"answer_id":51,"score":40,"body":"Second best", "owner":{"display_name":"Bob"},"content_license":"CC BY-SA 3.0"},
                {"question_id":45,"answer_id":52,"is_accepted":true,"score":1,"body":format!("<p>Use a path &amp; a flag.</p> {}", "extra ".repeat(120)), "owner":{"display_name":"A &amp; B"},"content_license":"CC BY-SA 4.0"}
            ]
        });
        let first = |item: &serde_json::Value| {
            let resp: SeResp = serde_json::from_value(serde_json::json!({"items":[item]})).unwrap();
            map_items(resp, "stackoverflow", "preserve paths", 1).remove(0)
        };
        let hit = first(&item);
        assert_eq!(hit.url, "https://stackoverflow.com/a/52");
        assert!(
            hit.snippet
                .starts_with("Accepted answer · A & B · CC BY-SA 4.0 · Use a path & a flag.")
        );
        assert!(hit.snippet.chars().count() <= 300);
        item["answers"][2]["owner"] = serde_json::Value::Null;
        assert_eq!(first(&item).url, "https://stackoverflow.com/a/51");
        item["answers"][1]["score"] = serde_json::json!(-2);
        assert!(first(&item).snippet.starts_with("Question · "));
        item["answers"][1]["score"] = serde_json::json!(42);
        item["link"] = serde_json::json!("https://stackoverflow.com/questions/999/wrong-path");
        assert!(first(&item).snippet.starts_with("Question · "));
    }

    #[test]
    fn request_params_use_one_query_and_thread_filter() {
        let params = search_params("rust hashmap", "stackoverflow", 20, None);
        let get = |name: &str| {
            params
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("q"), Some("rust hashmap"));
        assert_eq!(get("site"), Some("stackoverflow"));
        assert_eq!(get("pagesize"), Some("8"));
        assert_eq!(get("filter"), Some(THREAD_FILTER));
        assert_eq!(get("key"), None);
        let with_key = search_params("q", "dba", 3, Some("  secret  "));
        assert!(
            with_key
                .iter()
                .any(|(key, value)| *key == "key" && value == "secret")
        );
        let blank_key = search_params("q", "dba", 3, Some("  "));
        assert!(!blank_key.iter().any(|(key, _)| *key == "key"));
    }

    #[test]
    fn ordinary_errors_do_not_pause_unrelated_questions() {
        let invalid: SeResp = serde_json::from_str(r#"{"error_name":"bad_parameter"}"#).unwrap();
        let throttle: SeResp =
            serde_json::from_str(r#"{"error_name":"throttle_violation"}"#).unwrap();
        let busy: SeResp = serde_json::from_str(r#"{"backoff":90}"#).unwrap();
        assert_eq!(retry_delay(400, None, Some(&invalid)), None);
        assert_eq!(retry_delay(502, None, None), None);
        assert_eq!(
            retry_delay(400, None, Some(&throttle)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            retry_delay(429, Some(Duration::ZERO), None),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            retry_delay(503, Some(Duration::from_secs(10)), Some(&busy)),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            retry_delay(502, Some(Duration::from_secs(120)), Some(&busy)),
            Some(Duration::from_secs(120))
        );
        assert_eq!(retry_delay(200, None, Some(&busy)), None);
    }

    #[test]
    fn quota_and_backoff_skip_before_network() {
        let provider = StackExchangeProvider::new(Client::new(), StackExchangeConfig::default());
        assert!(provider.ensure_available().is_ok());
        provider.set_backoff(Duration::from_secs(60));
        let err = provider.ensure_available().unwrap_err().to_string();
        assert!(err.contains("paced:"), "{err}");
        assert!(err.contains("backoff"), "{err}");

        let quota = StackExchangeProvider::new(Client::new(), StackExchangeConfig::default());
        quota.observe_quota(5);
        quota.observe_quota(7);
        let err = quota.ensure_available().unwrap_err().to_string();
        assert!(err.contains("paced:"), "{err}");
        assert!(err.contains("quota"), "{err}");
        assert!(
            quota
                .available_at(Instant::now() + Duration::from_secs(86_401))
                .is_ok()
        );
    }
}
