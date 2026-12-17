//! Coverage-failure diagnostics derived from saved rows and their MCP
//! `warnings`, without re-running searches or changing the existing scores.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::dataset::Query;

/// Canonical primary causes, also in priority order used by `primary_cause`.
pub const CAUSES: [&str; 12] = [
    "search_error",
    "fetch_error",
    "no_provider_completed",
    "degraded_providers",
    "robots_disallowed",
    "no_matches",
    "weak_match",
    "fetch_warning",
    "other_warning",
    "other_error",
    "no_results",
    "evidence_miss",
];

fn string_list<'a>(row: &'a Value, key: &str) -> Vec<&'a str> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn results_empty(row: &Value) -> bool {
    row.get("results")
        .and_then(Value::as_array)
        .map(|results| results.is_empty())
        .unwrap_or(true)
}

fn is_failed(row: &Value) -> bool {
    !row.get("evidence_at")
        .map(|value| !value.is_null())
        .unwrap_or(false)
}

fn primary_cause(row: &Value) -> &'static str {
    let errors = string_list(row, "errors");
    let warnings = string_list(row, "warnings");
    if errors.iter().any(|error| error.starts_with("search:")) {
        return "search_error";
    }
    if errors.iter().any(|error| error.starts_with("fetch:")) {
        return "fetch_error";
    }
    if warnings
        .iter()
        .any(|warning| warning.starts_with("No provider completed"))
    {
        return "no_provider_completed";
    }
    if warnings
        .iter()
        .any(|warning| warning.starts_with("degraded providers:"))
    {
        return "degraded_providers";
    }
    if warnings
        .iter()
        .any(|warning| warning.contains("disallows this path in robots.txt"))
    {
        return "robots_disallowed";
    }
    if warnings
        .iter()
        .any(|warning| warning.starts_with("no matches"))
    {
        return "no_matches";
    }
    if warnings
        .iter()
        .any(|warning| warning.starts_with("weak match"))
    {
        return "weak_match";
    }
    if warnings
        .iter()
        .any(|warning| warning.starts_with("fetch_top"))
    {
        return "fetch_warning";
    }
    if !warnings.is_empty() {
        return "other_warning";
    }
    if !errors.is_empty() {
        return "other_error";
    }
    if results_empty(row) {
        return "no_results";
    }
    "evidence_miss"
}

fn cause_index(cause: &str) -> usize {
    CAUSES
        .iter()
        .position(|name| *name == cause)
        .expect("known coverage failure cause")
}

#[derive(Default)]
struct Counts {
    n: usize,
    unsolved: usize,
    with_warnings: usize,
    causes: [usize; CAUSES.len()],
}

impl Counts {
    fn add(&mut self, row: &Value) {
        self.n += 1;
        if !is_failed(row) {
            return;
        }
        self.unsolved += 1;
        if !string_list(row, "warnings").is_empty() {
            self.with_warnings += 1;
        }
        let cause = primary_cause(row);
        self.causes[cause_index(cause)] += 1;
    }

    fn to_value(&self) -> Value {
        let mut causes = Map::new();
        for (name, count) in CAUSES.iter().zip(self.causes) {
            causes.insert((*name).to_string(), json!(count));
        }
        let mut out = Map::new();
        out.insert("n".into(), json!(self.n));
        out.insert("unsolved".into(), json!(self.unsolved));
        out.insert("with_warnings".into(), json!(self.with_warnings));
        out.insert("causes".into(), Value::Object(causes));
        Value::Object(out)
    }
}

struct EngineFailures {
    name: String,
    all: Counts,
    by_lang: std::collections::BTreeMap<String, Counts>,
}

fn latest_rows<'a>(
    rows: &'a [Value],
    qs: &HashMap<String, Query>,
) -> Vec<(String, Vec<(String, &'a Value)>)> {
    let mut engines: Vec<(String, Vec<(String, &'a Value)>)> = Vec::new();
    for row in rows {
        let Some(qid) = row.get("qid").and_then(Value::as_str) else {
            continue;
        };
        if !qs.contains_key(qid) {
            continue;
        }
        let Some(engine) = row.get("engine").and_then(Value::as_str) else {
            continue;
        };
        let entries = match engines.iter_mut().find(|(name, _)| name == engine) {
            Some((_, entries)) => entries,
            None => {
                engines.push((engine.to_string(), Vec::new()));
                &mut engines.last_mut().expect("just pushed").1
            }
        };
        if let Some((_, existing)) = entries.iter_mut().find(|(id, _)| id == qid) {
            *existing = row;
        } else {
            entries.push((qid.to_string(), row));
        }
    }
    engines
}

pub fn coverage_failures(rows: &[Value], qs: &HashMap<String, Query>) -> Value {
    let mut engines: Vec<EngineFailures> = Vec::new();
    for (engine, entries) in latest_rows(rows, qs) {
        let mut failures = EngineFailures {
            name: engine,
            all: Counts::default(),
            by_lang: std::collections::BTreeMap::new(),
        };
        for (qid, row) in entries {
            failures.all.add(row);
            let lang = qs[&qid].lang.clone();
            failures.by_lang.entry(lang).or_default().add(row);
        }
        engines.push(failures);
    }
    let mut by_engine = Map::new();
    for engine in engines {
        let mut value = match engine.all.to_value() {
            Value::Object(map) => map,
            _ => unreachable!(),
        };
        let mut by_lang = Map::new();
        for (lang, counts) in engine.by_lang {
            by_lang.insert(lang, counts.to_value());
        }
        value.insert("by_lang".into(), Value::Object(by_lang));
        by_engine.insert(engine.name, Value::Object(value));
    }
    let mut out = Map::new();
    out.insert("by_engine".into(), Value::Object(by_engine));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(warnings: Option<Vec<&str>>, errors: Vec<&str>, results_empty: bool) -> Value {
        let results = if results_empty {
            json!([])
        } else {
            json!([{"title": "t", "url": "https://example.com", "snippet": "s"}])
        };
        let mut value = json!({
            "qid": "017-en",
            "engine": "pirgano",
            "results": results,
            "fetched": [],
            "errors": errors,
            "evidence_at": null
        });
        if let Some(warnings) = warnings {
            value["warnings"] = json!(warnings);
        }
        value
    }

    #[test]
    fn classifies_saved_warnings_and_legacy_signals() {
        assert_eq!(
            primary_cause(&row(None, vec!["search: boom"], true)),
            "search_error"
        );
        assert_eq!(
            primary_cause(&row(None, vec!["fetch: boom"], false)),
            "fetch_error"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec![
                    "No provider completed. Check connectivity or retry with more time."
                ]),
                vec![],
                true
            )),
            "no_provider_completed"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec![
                    "degraded providers: mojeek; coverage may be partial, retry later"
                ]),
                vec![],
                true
            )),
            "degraded_providers"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec![
                    "mojeek disallows this path in robots.txt. Do not retry it."
                ]),
                vec![],
                true
            )),
            "robots_disallowed"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec!["no matches; retry with shorter native-language terms"]),
                vec![],
                true
            )),
            "no_matches"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec![
                    "weak match (best entity_match 0.30); refine the query"
                ]),
                vec![],
                false
            )),
            "weak_match"
        );
        assert_eq!(
            primary_cause(&row(
                Some(vec![
                    "fetch_top 3 read no pages; call web_fetch on result URLs"
                ]),
                vec![],
                false
            )),
            "fetch_warning"
        );
        assert_eq!(
            primary_cause(&row(Some(vec!["some future warning"]), vec![], false)),
            "other_warning"
        );
        assert_eq!(
            primary_cause(&row(None, vec!["exec: boom"], false)),
            "other_error"
        );
        assert_eq!(
            primary_cause(&row(Some(vec![]), vec![], true)),
            "no_results"
        );
        // Legacy rows have no warnings field at all.
        assert_eq!(primary_cause(&row(None, vec![], false)), "evidence_miss");
    }

    #[test]
    fn aggregates_by_engine_language_and_deduplicates_latest_row() {
        let suite = crate::dataset::agents_suite();
        let qs: HashMap<String, Query> = suite
            .queries
            .into_iter()
            .map(|q| (q.id.clone(), q))
            .collect();
        let mut solved = row(Some(vec!["degraded providers: mojeek"]), vec![], false);
        solved["evidence_at"] = json!({"via": "snippet", "url": "https://example.com"});
        let degraded_es = {
            let mut value = row(
                Some(vec![
                    "degraded providers: mojeek; coverage may be partial, retry later",
                    "no matches; retry with shorter native-language terms",
                ]),
                vec![],
                true,
            );
            value["qid"] = json!("017-es");
            value
        };
        let failures = coverage_failures(&[solved, degraded_es], &qs);
        let pirgano = &failures["by_engine"]["pirgano"];
        assert_eq!(pirgano["n"], json!(2));
        assert_eq!(pirgano["unsolved"], json!(1));
        assert_eq!(pirgano["with_warnings"], json!(1));
        assert_eq!(pirgano["causes"]["degraded_providers"], json!(1));
        assert_eq!(pirgano["causes"]["evidence_miss"], json!(0));
        assert_eq!(pirgano["by_lang"]["en"]["n"], json!(1));
        assert_eq!(pirgano["by_lang"]["en"]["unsolved"], json!(0));
        assert_eq!(pirgano["by_lang"]["es"]["n"], json!(1));
        assert_eq!(
            pirgano["by_lang"]["es"]["causes"]["degraded_providers"],
            json!(1)
        );
        assert_eq!(pirgano["by_lang"]["es"]["with_warnings"], json!(1));

        let mut degraded = row(Some(vec!["degraded providers: mojeek"]), vec![], true);
        degraded["qid"] = json!("017-es");
        let mut legacy = row(None, vec![], false);
        legacy["qid"] = json!("017-es");
        let failures = coverage_failures(&[degraded, legacy], &qs);
        let pirgano = &failures["by_engine"]["pirgano"];
        assert_eq!(pirgano["n"], json!(1));
        assert_eq!(pirgano["unsolved"], json!(1));
        assert_eq!(pirgano["with_warnings"], json!(0));
        assert_eq!(pirgano["causes"]["evidence_miss"], json!(1));
        assert_eq!(pirgano["causes"]["degraded_providers"], json!(0));
    }
}
