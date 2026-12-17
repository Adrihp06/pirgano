//! MCP engine wrappers and response parsers.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::mcp::{Mcp, ToolError};
use crate::model::{Fetched, Hit};
use crate::pyjson::{dumps, py_str};

pub trait QueryEngine {
    fn name(&self) -> &str;
    fn search_only(&self) -> bool;
    fn search(&mut self, query: &str, k: usize) -> Result<(Vec<Hit>, String), ToolError>;
    fn fetch(
        &mut self,
        url: &str,
        query: &str,
        tokens: usize,
    ) -> Result<(Fetched, String), ToolError>;
}

pub struct EngineConfig<'a> {
    pub engines: &'a str,
    pub bin: &'a str,
    pub free_search: &'a str,
    pub timeout: f64,
    pub web_engines: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    Pirgano,
    FreeSearch,
}

pub struct Engine {
    pub name: String,
    pub search_only: bool,
    pub mcp: Mcp,
    pub kind: EngineKind,
}

const KEEP_ENV: [&str; 8] = [
    "PATH",
    "LANG",
    "LC_ALL",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "SSL_CERT_FILE",
];

fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub(crate) fn isolated_env(
    tmp: &Path,
    web_engines: bool,
) -> Result<BTreeMap<OsString, OsString>, String> {
    let mut env: BTreeMap<OsString, OsString> = BTreeMap::new();
    for key in KEEP_ENV {
        if let Some(value) = std::env::var_os(key) {
            env.insert(OsString::from(key), value);
        }
    }
    let home = tmp.join("home");
    std::fs::create_dir(&home).map_err(|error| error.to_string())?;
    let home_os = home.as_os_str().to_os_string();
    for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        env.insert(OsString::from(key), home_os.clone());
    }
    env.insert(
        OsString::from("XDG_CONFIG_HOME"),
        home.join("config").as_os_str().to_os_string(),
    );
    env.insert(OsString::from("PIRGANO_KEYLESS"), OsString::from("1"));
    env.insert(
        OsString::from("PIRGANO_ENABLE_WEB_ENGINES"),
        OsString::from(if web_engines { "1" } else { "0" }),
    );
    env.insert(
        OsString::from("PIRGANO_CACHE_DIR"),
        tmp.join("pirgano-cache").into_os_string(),
    );
    Ok(env)
}

pub fn make_engines(config: &EngineConfig<'_>, tmp: &Path) -> Result<Vec<Engine>, String> {
    let mut env = isolated_env(tmp, config.web_engines)?;
    let uv_cache = std::env::var_os("UV_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache/uv"));
    env.insert(OsString::from("UV_CACHE_DIR"), uv_cache.into_os_string());

    env.insert(
        OsString::from("SEARCH_MCP_CACHE_DIR"),
        tmp.join("fs-cache").into_os_string(),
    );

    let mut out: Vec<Engine> = Vec::new();
    for name in config.engines.split(',') {
        if out.iter().any(|e| e.name == name) {
            return Err(format!("duplicate engine '{name}'"));
        }
        match name {
            "pirgano" => out.push(Engine {
                name: "pirgano".into(),
                search_only: false,
                mcp: Mcp::new(
                    vec![config.bin.to_string(), "mcp".into()],
                    env.clone(),
                    config.timeout,
                ),
                kind: EngineKind::Pirgano,
            }),
            "free-search" => {
                let command = shlex::split(config.free_search)
                    .ok_or_else(|| "No closing quotation".to_string())?;
                if command.is_empty() {
                    return Err("Empty free-search command".into());
                }
                out.push(Engine {
                    name: "free-search".into(),
                    search_only: false,
                    mcp: Mcp::new(command, env.clone(), config.timeout),
                    kind: EngineKind::FreeSearch,
                });
            }
            other => return Err(format!("unknown engine '{other}'")),
        }
    }
    if out.is_empty() {
        return Err("Select pirgano or free-search.".into());
    }
    Ok(out)
}

pub fn make_hit(title: &str, url: &str, snippet: &str, date: Option<String>) -> Hit {
    Hit {
        title: title.to_string(),
        url: url.to_string(),
        snippet: snippet.chars().take(1200).collect(),
        date,
    }
}

fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn field_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) if py_truthy(other) => py_str(other),
        Some(_) => String::new(),
    }
}

pub fn parse_pirgano(text: &str) -> Result<Vec<Hit>, ToolError> {
    let data: Value =
        serde_json::from_str(text).map_err(|error| ToolError::Message(error.to_string()))?;
    if let Some(error) = data.get("error")
        && py_truthy(error)
    {
        return Err(ToolError::Rpc(py_str(error).chars().take(300).collect()));
    }
    let mut out = Vec::new();
    if let Some(results) = data.get("results").and_then(Value::as_array) {
        for result in results {
            let facts = result
                .get("place")
                .and_then(Value::as_object)
                .map(|place| place.values().map(py_str).collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let snippet = format!(
                "{} {}",
                result.get("snippet").and_then(Value::as_str).unwrap_or(""),
                facts
            )
            .trim()
            .to_string();
            let date = match result.get("published_at") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(other) => Some(py_str(other)),
            };
            out.push(make_hit(
                &field_or_empty(result.get("title")),
                &field_or_empty(result.get("url")),
                &snippet,
                date,
            ));
        }
    }
    Ok(out)
}

static FREE_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^## [0-9]+\. ").expect("free-search split regex"));
static FREE_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^<(https?://[^>]+)>").expect("free-search url regex"));
static FREE_DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^_.*?(\d{4}-\d\d-\d\d)").expect("free-search date regex"));

pub fn parse_free_search(text: &str) -> Vec<Hit> {
    let mut out = Vec::new();
    for block in FREE_SPLIT_RE.split(text).skip(1) {
        let block = block.split("\nnotes:").next().unwrap_or("");
        let block = block.split("\nnext:").next().unwrap_or("");
        let lines: Vec<&str> = block.lines().collect();
        if lines.is_empty() {
            continue;
        }
        let url = lines.iter().find_map(|line| {
            FREE_URL_RE
                .captures(line.trim())
                .and_then(|caps| caps.get(1).map(|m| m.as_str().to_string()))
        });
        let Some(url) = url else {
            continue;
        };
        let date = FREE_DATE_RE
            .captures(block)
            .and_then(|caps| caps.get(1).map(|m| m.as_str().to_string()));
        let snippet = lines
            .iter()
            .filter(|line| line.starts_with('>'))
            .map(|line| line.trim_start_matches(['>', ' ']))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(make_hit(lines[0], &url, &snippet, date));
    }
    out
}

impl QueryEngine for Engine {
    fn name(&self) -> &str {
        &self.name
    }

    fn search_only(&self) -> bool {
        self.search_only
    }

    fn search(&mut self, query: &str, k: usize) -> Result<(Vec<Hit>, String), ToolError> {
        match self.kind {
            EngineKind::Pirgano => {
                let text = self
                    .mcp
                    .call("web_search", json!({"query": query, "max_results": k}))?;
                let hits = parse_pirgano(&text)?;
                Ok((hits, text))
            }
            EngineKind::FreeSearch => {
                let text = self
                    .mcp
                    .call("search", json!({"query": query, "limit": k}))?;
                let hits = parse_free_search(&text);
                Ok((hits, text))
            }
        }
    }

    fn fetch(
        &mut self,
        url: &str,
        query: &str,
        tokens: usize,
    ) -> Result<(Fetched, String), ToolError> {
        match self.kind {
            EngineKind::Pirgano => {
                let text = self.mcp.call(
                    "web_fetch",
                    json!({"url": url, "query": query, "max_tokens": tokens}),
                )?;
                let data: Value = serde_json::from_str(&text)
                    .map_err(|error| ToolError::Message(error.to_string()))?;
                let content_value = data.get("content");
                let content_text = match content_value {
                    None => String::new(),
                    Some(value) => py_str(value),
                };
                let error_value = data.get("error");
                if error_value.map(py_truthy).unwrap_or(false)
                    || content_text.starts_with("could not read")
                {
                    let message = match error_value {
                        Some(value) if py_truthy(value) => py_str(value),
                        _ => content_text,
                    };
                    return Err(ToolError::Message(message.chars().take(300).collect()));
                }
                let title = match data.get("title") {
                    Some(value) if py_truthy(value) => py_str(value),
                    _ => String::new(),
                };
                let page = Fetched::new(
                    url,
                    data["url"].as_str(),
                    format!("{title}\n{content_text}"),
                );
                Ok((page, text))
            }
            EngineKind::FreeSearch => {
                let code = format!(
                    "async () => await web.fetch({})",
                    dumps(&Value::String(url.to_string()), true, None)
                );
                let text = self.mcp.call(
                    "exec",
                    json!({
                        "code": code,
                        "max_tokens": tokens.max(500) as i64,
                        "timeout_s": 45
                    }),
                )?;
                Ok((Fetched::new(url, None, text.clone()), text))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: &str = r#"# q — 2 results
## 1. Python releases
<https://endoflife.date/python>
_endoflife · record · dated 2026-12-08 · score 0.08_
> Latest release 3.15.3

## 2. Other
<https://example.com/x>
_duckduckgo · score 0.01_
> nothing

notes: ignore me
"#;

    #[test]
    fn parses_free_search_and_pirgano() {
        let hits = parse_free_search(FREE);
        assert_eq!(
            hits.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
            ["https://endoflife.date/python", "https://example.com/x"]
        );
        assert_eq!(hits[0].date.as_deref(), Some("2026-12-08"));
        assert!(!hits[1].snippet.contains("ignore"));
        let hits = parse_pirgano(
            r#"{"results":[{"title":"t","url":"u","snippet":"s","published_at":"2026-01-02","place":{"phone":"1"}}]}"#,
        )
        .unwrap();
        assert_eq!(hits[0].snippet, "s 1");
        assert_eq!(hits[0].date.as_deref(), Some("2026-01-02"));
        let error = parse_pirgano(r#"{"error":"boom"}"#).unwrap_err();
        assert!(matches!(error, ToolError::Rpc(_)));
        assert_eq!(error.message(), "boom");
    }

    #[test]
    fn make_engines_isolates_env_and_parses_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let config = EngineConfig {
            engines: "pirgano,free-search",
            bin: "pirgano",
            free_search: "uvx free-search-mcp@1.0.1",
            timeout: 10.0,
            web_engines: true,
        };
        let engines = make_engines(&config, tmp.path()).unwrap();
        assert_eq!(engines.len(), 2);
        let free = &engines[1];
        assert_eq!(free.mcp.cmd, ["uvx", "free-search-mcp@1.0.1"]);
        for engine in &engines {
            let env = &engine.mcp.env;
            assert!(!env.contains_key(std::ffi::OsStr::new("OURRS_API_KEY")));
            assert_eq!(
                env.get(std::ffi::OsStr::new("HOME")).unwrap(),
                std::ffi::OsStr::new(tmp.path().join("home").as_os_str())
            );
            assert_eq!(
                env.get(std::ffi::OsStr::new("PIRGANO_KEYLESS")).unwrap(),
                std::ffi::OsStr::new("1")
            );
            assert_eq!(
                env.get(std::ffi::OsStr::new("PIRGANO_ENABLE_WEB_ENGINES"))
                    .unwrap(),
                std::ffi::OsStr::new("1")
            );
        }
        let isolated = tempfile::tempdir().unwrap();
        let without_html = make_engines(
            &EngineConfig {
                web_engines: false,
                ..config
            },
            isolated.path(),
        )
        .unwrap();
        assert_eq!(
            without_html[0].mcp.env[std::ffi::OsStr::new("PIRGANO_ENABLE_WEB_ENGINES")],
            "0"
        );
        let bad_tmp = tempfile::tempdir().unwrap();
        let bad = EngineConfig {
            engines: "nope",
            bin: "pirgano",
            free_search: "uvx free-search-mcp@1.0.1",
            timeout: 10.0,
            web_engines: true,
        };
        let error = match make_engines(&bad, bad_tmp.path()) {
            Ok(_) => panic!("unknown engine should fail"),
            Err(error) => error,
        };
        assert_eq!(error, "unknown engine 'nope'");
    }
}
