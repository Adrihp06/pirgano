//! Small live discovery check over one MCP process, with the original rubric.

use std::collections::BTreeSet;
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use serde_json::{Map, Value, json};

use crate::dataset::{self, DiscoveryCase};
use crate::engines::isolated_env;
use crate::mcp::Mcp;
use crate::pyjson::{dumps, round_int};
use crate::text::{casefold, percent_decode, strip_combining_nfd};

#[derive(Clone, Debug)]
pub struct DiscoveryOptions {
    pub live: bool,
    pub pause_ms: u64,
    pub bin: String,
}

fn url_parts(url: &str) -> (String, String) {
    if let Ok(parsed) = url::Url::parse(url) {
        let host = parsed.host_str().unwrap_or("").to_lowercase();
        return (host, parsed.path().to_string());
    }
    (String::new(), String::new())
}

pub fn evaluate(case: &DiscoveryCase, hit: &Value) -> Result<bool, String> {
    let url = hit.get("url").and_then(Value::as_str).unwrap_or("");
    let (host, path) = url_parts(url);
    if !(host == case.domain || host.ends_with(&format!(".{}", case.domain))) {
        return Err(format!(
            "{} leaked a result outside {}",
            case.provider, case.domain
        ));
    }
    let sources = hit
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let attributed = sources.iter().any(|source| {
        source
            .as_str()
            .map(|text| text.starts_with(&format!("{}:", case.provider)))
            .unwrap_or(false)
    });
    if !attributed {
        return Err(format!(
            "Missing index attribution for {} on {}",
            case.provider, case.domain
        ));
    }
    if case.query.starts_with('@') {
        let left = casefold(path.trim_matches('/').trim_start_matches('@'));
        let right = casefold(&case.query[1..]);
        return Ok(left == right);
    }
    let text = format!(
        "{} {} {}",
        percent_decode(&path),
        hit.get("title").and_then(Value::as_str).unwrap_or(""),
        hit.get("snippet").and_then(Value::as_str).unwrap_or("")
    );
    let text = strip_combining_nfd(&casefold(&text));
    let mut all = true;
    for pattern in &case.patterns {
        let regex = Regex::new(pattern).map_err(|error| error.to_string())?;
        if !regex.is_match(&text).unwrap_or(false) {
            all = false;
        }
    }
    Ok(all)
}

pub fn run(opts: &DiscoveryOptions) -> Result<(), String> {
    if !opts.live {
        return Err("--live is required".into());
    }
    let cases = dataset::discovery_cases();
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut incomplete = 0;
    let mut failures = 0;
    let mut client = Mcp::new(
        vec![
            opts.bin.clone(),
            "--profile".into(),
            "web".into(),
            "mcp".into(),
        ],
        isolated_env(tmp.path(), true)?,
        20.0,
    );
    let mut nonempty = 0i64;
    let mut topical = 0i64;
    for (index, case) in cases.iter().enumerate() {
        if index > 0 {
            thread::sleep(Duration::from_millis(opts.pause_ms));
        }
        let start = Instant::now();
        let arguments = json!({
            "query": case.query,
            "providers": [case.provider],
            "allow_domains": [case.domain],
            "lang": case.lang,
            "max_results": 4,
            "time_budget_ms": 6800
        });
        let raw = match client.call("web_search", arguments) {
            Ok(text) => text,
            Err(_) => {
                failures += 1;
                println!(
                    "{}",
                    json!({"provider":case.provider,"domain":case.domain,"query":case.query,"error":"search failed"})
                );
                let _ = std::io::stdout().flush();
                continue;
            }
        };
        let reply: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        let hits = reply
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| "response has no results".to_string())?;
        let mut matched = 0i64;
        let mut invalid = None;
        for hit in &hits {
            match evaluate(case, hit) {
                Ok(true) => matched += 1,
                Ok(false) => {}
                Err(reason) => {
                    invalid = Some(reason);
                    break;
                }
            }
        }
        if let Some(reason) = invalid {
            failures += 1;
            println!(
                "{}",
                json!({"provider":case.provider,"domain":case.domain,"query":case.query,"error":reason})
            );
            continue;
        }
        if !hits.is_empty() {
            nonempty += 1;
        }
        if matched > 0 {
            topical += 1;
        }
        let mut sources = BTreeSet::new();
        for hit in &hits {
            if let Some(items) = hit.get("sources").and_then(Value::as_array) {
                for item in items {
                    if let Some(source) = item.as_str() {
                        sources.insert(source.to_string());
                    }
                }
            }
        }
        let warnings = reply.get("warnings").cloned().unwrap_or_else(|| json!([]));
        if warnings.as_array().is_some_and(|w| !w.is_empty()) {
            incomplete += 1;
        }
        let ms = round_int(start.elapsed().as_secs_f64() * 1000.0);
        let mut line = Map::new();
        line.insert("provider".into(), json!(case.provider));
        line.insert("domain".into(), json!(case.domain));
        line.insert("query".into(), json!(case.query));
        line.insert("hits".into(), json!(hits.len() as i64));
        line.insert("topic_matches".into(), json!(matched));
        line.insert("ms".into(), json!(ms));
        line.insert(
            "sources".into(),
            json!(sources.into_iter().collect::<Vec<_>>()),
        );
        line.insert("warnings".into(), warnings);
        println!("{}", dumps(&Value::Object(line), false, None));
        let _ = std::io::stdout().flush();
    }
    client.close();
    println!(
        "{}/{} nonempty, {}/{} with topical evidence, {incomplete} with warnings, {failures} failed",
        nonempty,
        cases.len(),
        topical,
        cases.len()
    );
    if failures > 0 {
        return Err(format!("{failures} discovery checks failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn case(
        provider: &str,
        domain: &str,
        query: &str,
        lang: &str,
        patterns: &[&str],
    ) -> DiscoveryCase {
        DiscoveryCase {
            provider: provider.into(),
            domain: domain.into(),
            query: query.into(),
            lang: lang.into(),
            patterns: patterns.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn scope_attribution_and_topic_checks() {
        let c = case(
            "people",
            "youtube.com",
            "viajes por libre",
            "es",
            &["viaj", "libre"],
        );
        let hit = json!({
            "url": "https://www.youtube.com/watch?v=1",
            "title": "Viajes por libre",
            "snippet": "Consejos para viajar",
            "sources": ["people:youtube"]
        });
        assert_eq!(evaluate(&c, &hit), Ok(true));
        let outside = json!({
            "url": "https://vimeo.com/1",
            "sources": ["people:youtube"]
        });
        assert_eq!(
            evaluate(&c, &outside),
            Err("people leaked a result outside youtube.com".into())
        );
        let unattributed = json!({
            "url": "https://www.youtube.com/watch?v=1",
            "title": "Viajes por libre",
            "snippet": "",
            "sources": ["duckduckgo:web"]
        });
        assert_eq!(
            evaluate(&c, &unattributed),
            Err("Missing index attribution for people on youtube.com".into())
        );
    }

    #[test]
    fn identity_query_and_accent_stripping() {
        let c = case("people", "github.com", "@rust-lang", "en", &["rust-lang"]);
        let hit = json!({
            "url": "https://github.com/rust-lang",
            "title": "rust-lang",
            "snippet": "",
            "sources": ["people:github"]
        });
        assert_eq!(evaluate(&c, &hit), Ok(true));
        let at_hit = json!({
            "url": "https://github.com/@rust-lang",
            "title": "",
            "snippet": "",
            "sources": ["people:github"]
        });
        assert_eq!(evaluate(&c, &at_hit), Ok(true));
        let c = case(
            "discussions",
            "reddit.com",
            "app organizar viajes itinerario",
            "es",
            &["viaj|itiner", "app|aplicacion"],
        );
        let hit = json!({
            "url": "https://www.reddit.com/r/travel",
            "title": "Aplicación para viajar",
            "snippet": "planifica tu itinerario",
            "sources": ["discussions:reddit"]
        });
        assert_eq!(evaluate(&c, &hit), Ok(true));
    }

    #[test]
    fn exported_cases_keep_original_order_and_count() {
        let cases = dataset::discovery_cases();
        assert_eq!(cases.len(), 7);
        assert_eq!(cases[0].provider, "people");
        assert_eq!(cases[0].domain, "youtube.com");
        assert_eq!(cases[5].query, "@rust-lang");
    }
}
