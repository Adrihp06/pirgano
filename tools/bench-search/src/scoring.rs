//! Scoring, aggregation, bootstrap intervals and markdown identical in structure
//! to the original agent benchmark.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::dataset::Query;
use crate::failures::{CAUSES, coverage_failures};
use crate::pyjson::{py_str, py_sum_floats, round_digits};
use crate::pyrandom::PyRandom;
use crate::text::{coverage, domain_of, in_domains};

pub const LOW_QUALITY: [&str; 6] = [
    "pinterest.com",
    "quora.com",
    "answers.com",
    "scribd.com",
    "tiktok.com",
    "facebook.com",
];

fn months() -> HashMap<&'static str, u32> {
    [
        ("jan", 1),
        ("feb", 2),
        ("mar", 3),
        ("apr", 4),
        ("may", 5),
        ("jun", 6),
        ("jul", 7),
        ("aug", 8),
        ("sep", 9),
        ("oct", 10),
        ("nov", 11),
        ("dec", 12),
    ]
    .into_iter()
    .collect()
}

static ISO_DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(20[0-3]\d)[-/](\d\d)[-/](\d\d)").expect("iso date regex"));
static MONTH_DAY_YEAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.? (\d{1,2}),? (20[0-3]\d)",
    )
    .expect("month day year regex")
});
static DAY_MONTH_YEAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(\d{1,2}) (jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.? (20[0-3]\d)",
    )
    .expect("day month year regex")
});

pub fn newest_date(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let months = months();
    let mut found: Vec<(i32, u32, u32)> = Vec::new();
    for caps in ISO_DATE_RE.captures_iter(text) {
        let parse = |i: usize| caps.get(i).and_then(|m| m.as_str().parse::<i32>().ok());
        if let (Some(y), Some(m), Some(d)) = (parse(1), parse(2), parse(3)) {
            found.push((y, m as u32, d as u32));
        }
    }
    for caps in MONTH_DAY_YEAR_RE.captures_iter(text) {
        let m = caps
            .get(1)
            .map(|x| x.as_str().to_lowercase())
            .unwrap_or_default();
        let d = caps.get(2).and_then(|x| x.as_str().parse::<u32>().ok());
        let y = caps.get(3).and_then(|x| x.as_str().parse::<i32>().ok());
        if let (Some(month), Some(day), Some(year)) = (months.get(m.as_str()), d, y) {
            found.push((year, *month, day));
        }
    }
    for caps in DAY_MONTH_YEAR_RE.captures_iter(text) {
        let d = caps.get(1).and_then(|x| x.as_str().parse::<u32>().ok());
        let m = caps
            .get(2)
            .map(|x| x.as_str().to_lowercase())
            .unwrap_or_default();
        let y = caps.get(3).and_then(|x| x.as_str().parse::<i32>().ok());
        if let (Some(day), Some(month), Some(year)) = (d, months.get(m.as_str()), y) {
            found.push((year, *month, day));
        }
    }
    found
        .into_iter()
        .filter_map(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d))
        .filter(|date| *date <= today)
        .max()
}

fn value_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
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

fn number_field(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

pub fn score_row(q: &Query, row: &Value) -> Value {
    let today = NaiveDate::parse_from_str(value_str(row, "date"), "%Y-%m-%d")
        .unwrap_or_else(|_| chrono::Local::now().date_naive());
    let results: &[Value] = row
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let top: Vec<&Value> = results.iter().take(3).collect();
    let texts: Vec<String> = top
        .iter()
        .map(|r| format!("{}\n{}", value_str(r, "title"), value_str(r, "snippet")))
        .collect();
    let relevant: Vec<bool> = top
        .iter()
        .zip(texts.iter())
        .map(|(r, text)| {
            coverage(&q.evidence, text) >= 0.5 || in_domains(value_str(r, "url"), &q.domains)
        })
        .collect();
    let dates: Vec<Option<NaiveDate>> = top
        .iter()
        .zip(texts.iter())
        .map(|(r, text)| {
            let date_text = match r.get("date") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => text.clone(),
                Some(other) => py_str(other),
            };
            let combined = format!("{} {} {}", date_text, value_str(r, "url"), text);
            newest_date(&combined, today)
        })
        .collect();
    let evidence = row.get("evidence_at").filter(|value| !value.is_null());
    let solved = if evidence.is_some() { 1.0 } else { 0.0 };
    let tte = evidence
        .filter(|value| py_truthy(value))
        .and_then(|value| value.get("s"))
        .and_then(Value::as_f64);
    let solved_snippets = results.iter().any(|r| {
        let text = format!("{}\n{}", value_str(r, "title"), value_str(r, "snippet"));
        coverage(&q.evidence, &text) == 1.0
    });
    let top3_precision = relevant.iter().filter(|v| **v).count() as f64 / 3.0;
    let top3_coverage = texts
        .iter()
        .map(|text| coverage(&q.evidence, text))
        .fold(0.0_f64, f64::max);
    let authority_top3 = if q.domains.is_empty() {
        None
    } else {
        Some(
            if top
                .iter()
                .any(|r| in_domains(value_str(r, "url"), &q.domains))
            {
                1.0
            } else {
                0.0
            },
        )
    };
    let low_quality_top3 = top
        .iter()
        .filter(|r| in_domains(value_str(r, "url"), &LOW_QUALITY.map(String::from)))
        .count() as f64
        / 3.0;
    let distinct_domains: BTreeSet<String> =
        top.iter().map(|r| domain_of(value_str(r, "url"))).collect();
    let dated_top3 = if q.fresh {
        Some(dates.iter().filter(|d| d.is_some()).count() as f64 / 3.0)
    } else {
        None
    };
    let fresh_365d_top3 = if q.fresh {
        Some(
            dates
                .iter()
                .filter(|d| {
                    d.map(|date| (today - date).num_days() <= 365)
                        .unwrap_or(false)
                })
                .count() as f64
                / 3.0,
        )
    } else {
        None
    };
    let errors = row.get("errors").map(py_truthy).unwrap_or(false);
    let mut out = Map::new();
    out.insert("solved".into(), json!(solved));
    out.insert(
        "solved_snippets".into(),
        json!(if solved_snippets { 1.0 } else { 0.0 }),
    );
    out.insert("tte_s".into(), json!(tte));
    out.insert("time_s".into(), json!(number_field(row, "time_s")));
    out.insert("calls".into(), json!(number_field(row, "calls")));
    out.insert("tokens".into(), json!(number_field(row, "tokens")));
    out.insert("top3_precision".into(), json!(top3_precision));
    out.insert("top3_coverage".into(), json!(top3_coverage));
    out.insert("authority_top3".into(), json!(authority_top3));
    out.insert("low_quality_top3".into(), json!(low_quality_top3));
    out.insert(
        "distinct_domains_top3".into(),
        json!(distinct_domains.len() as f64),
    );
    out.insert("dated_top3".into(), json!(dated_top3));
    out.insert("fresh_365d_top3".into(), json!(fresh_365d_top3));
    out.insert("error".into(), json!(if errors { 1.0 } else { 0.0 }));
    out.insert(
        "no_results".into(),
        json!(if results.is_empty() { 1.0 } else { 0.0 }),
    );
    Value::Object(out)
}

pub fn pct(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let i = (sorted.len() - 1) as f64 * p;
    let lo = i.trunc() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * (i - lo as f64))
}

pub fn mean_values(values: impl IntoIterator<Item = Option<f64>>) -> Option<f64> {
    let filtered: Vec<f64> = values.into_iter().flatten().collect();
    if filtered.is_empty() {
        None
    } else {
        Some(py_sum_floats(filtered.iter().copied()) / filtered.len() as f64)
    }
}

/// MKQA's paired rate difference. Each input is (net successes, observations)
/// for one intent. Keep that intent's translations together on every draw,
/// including unequal group sizes when a diagnostic excludes some pairs.
pub fn paired_rate_interval(changes: &[(i32, usize)], seed: i64) -> Option<[f64; 2]> {
    if changes.is_empty() || changes.iter().any(|&(_, n)| n == 0) {
        return None;
    }
    let mut rng = PyRandom::new(seed);
    let mut boot = Vec::with_capacity(10000);
    for _ in 0..10000 {
        let (d, n) = (0..changes.len())
            .map(|_| changes[rng.randbelow(changes.len())])
            .fold((0i64, 0), |(d, n), (delta, size)| {
                (d + i64::from(delta), n + size)
            });
        boot.push(d as f64 / n as f64);
    }
    boot.sort_by(f64::total_cmp);
    Some([boot[249], boot[9749]])
}

pub fn bootstrap_ci(by_intent: &BTreeMap<i64, Vec<f64>>, n: usize, seed: i64) -> Option<Vec<f64>> {
    if by_intent.len() < 2 {
        return None;
    }
    let groups: Vec<&Vec<f64>> = by_intent.values().collect();
    let mut rng = PyRandom::new(seed);
    let mut means = Vec::with_capacity(n);
    for _ in 0..n {
        let picks = rng.choices_indices(groups.len(), groups.len());
        let values: Vec<f64> = picks
            .into_iter()
            .flat_map(|pick| groups[pick].iter().copied())
            .collect();
        means.push(py_sum_floats(values.iter().copied()) / values.len() as f64);
    }
    let lo = pct(&means, 0.025)?;
    let hi = pct(&means, 0.975)?;
    Some(vec![round_digits(lo, 3), round_digits(hi, 3)])
}

const AGGREGATE_KEYS: [&str; 14] = [
    "solved",
    "solved_snippets",
    "top3_precision",
    "top3_coverage",
    "authority_top3",
    "low_quality_top3",
    "distinct_domains_top3",
    "dated_top3",
    "fresh_365d_top3",
    "calls",
    "tokens",
    "time_s",
    "error",
    "no_results",
];

pub fn aggregate(scores: &[Value]) -> Value {
    let mut out = Map::new();
    out.insert("n".into(), json!(scores.len() as i64));
    for key in AGGREGATE_KEYS {
        let mean = mean_values(
            scores
                .iter()
                .map(|score| score.get(key).and_then(Value::as_f64)),
        );
        out.insert(
            key.into(),
            mean.map(|m| json!(round_digits(m, 3)))
                .unwrap_or(Value::Null),
        );
    }
    let tte: Vec<f64> = scores
        .iter()
        .filter_map(|score| score.get("tte_s").and_then(Value::as_f64))
        .collect();
    for (name, p) in [("tte_p50_s", 0.5), ("tte_p90_s", 0.9)] {
        let value = if tte.is_empty() {
            Value::Null
        } else {
            json!(round_digits(pct(&tte, p).unwrap_or(0.0), 2))
        };
        out.insert(name.into(), value);
    }
    Value::Object(out)
}

pub fn summarize(rows: &[Value], qs: &HashMap<String, Query>, baseline: &str) -> Value {
    // Preserve Python dict insertion order for engines and queries per engine.
    let mut scored: Vec<(String, Vec<(String, Value)>)> = Vec::new();
    for row in rows {
        let Some(qid) = row.get("qid").and_then(Value::as_str) else {
            continue;
        };
        let Some(q) = qs.get(qid) else {
            continue;
        };
        let Some(engine) = row.get("engine").and_then(Value::as_str) else {
            continue;
        };
        let score = score_row(q, row);
        let entry = match scored.iter_mut().find(|(name, _)| name == engine) {
            Some((_, entries)) => entries,
            None => {
                scored.push((engine.to_string(), Vec::new()));
                &mut scored.last_mut().expect("just pushed").1
            }
        };
        if let Some((_, existing)) = entry.iter_mut().find(|(id, _)| id == qid) {
            *existing = score;
        } else {
            entry.push((qid.to_string(), score));
        }
    }

    let mut engines = Map::new();
    for (engine, by_q) in &scored {
        let mut detail = Map::new();
        let mut all = aggregate(
            &by_q
                .iter()
                .map(|(_, score)| score.clone())
                .collect::<Vec<_>>(),
        );
        let mut groups: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
        for (qid, score) in by_q {
            let intent = qs[qid].intent;
            let solved = score.get("solved").and_then(Value::as_f64).unwrap_or(0.0);
            groups.entry(intent).or_default().push(solved);
        }
        if let Some(obj) = all.as_object_mut() {
            obj.insert(
                "solved_ci95".into(),
                bootstrap_ci(&groups, 2000, 0)
                    .map(|ci| json!(ci))
                    .unwrap_or(Value::Null),
            );
        }
        detail.insert("all".into(), all);
        for field in ["lang", "cat"] {
            let values: BTreeSet<String> = by_q
                .iter()
                .map(|(qid, _)| {
                    let q = &qs[qid];
                    if field == "lang" {
                        q.lang.clone()
                    } else {
                        q.cat.clone()
                    }
                })
                .collect();
            for value in values {
                let scores: Vec<Value> = by_q
                    .iter()
                    .filter(|(qid, _)| {
                        let q = &qs[qid];
                        if field == "lang" {
                            q.lang == value
                        } else {
                            q.cat == value
                        }
                    })
                    .map(|(_, score)| score.clone())
                    .collect();
                detail.insert(format!("{field}:{value}"), aggregate(&scores));
            }
        }
        engines.insert(engine.clone(), Value::Object(detail));
    }

    let base: &[(String, Value)] = scored
        .iter()
        .find(|(name, _)| name == baseline)
        .map(|(_, entries)| entries.as_slice())
        .unwrap_or(&[]);
    let mut paired = Map::new();
    for (engine, by_q) in &scored {
        if engine == baseline {
            continue;
        }
        let base_map: HashMap<&str, &Value> = base
            .iter()
            .map(|(qid, score)| (qid.as_str(), score))
            .collect();
        let mut common: Vec<&str> = by_q
            .iter()
            .filter_map(|(qid, _)| base_map.contains_key(qid.as_str()).then_some(qid.as_str()))
            .collect();
        common.sort_unstable();
        if common.is_empty() {
            continue;
        }
        let other_map: HashMap<&str, &Value> = by_q
            .iter()
            .map(|(qid, score)| (qid.as_str(), score))
            .collect();
        let mut diff: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
        let mut only_baseline = 0i64;
        let mut only_other = 0i64;
        let mut all_diffs = Vec::new();
        for qid in &common {
            let a = base_map[qid]
                .get("solved")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let b = other_map[qid]
                .get("solved")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if a > b {
                only_baseline += 1;
            }
            if a < b {
                only_other += 1;
            }
            let delta = a - b;
            all_diffs.push(delta);
            diff.entry(qs[*qid].intent).or_default().push(delta);
        }
        let mut both: Vec<f64> = Vec::new();
        for qid in &common {
            if let (Some(a), Some(b)) = (
                base_map[qid].get("tte_s").and_then(Value::as_f64),
                other_map[qid].get("tte_s").and_then(Value::as_f64),
            ) {
                both.push(a - b);
            }
        }
        let mut pair = Map::new();
        pair.insert("n".into(), json!(common.len() as i64));
        pair.insert("only_baseline_solved".into(), json!(only_baseline));
        pair.insert("only_other_solved".into(), json!(only_other));
        pair.insert(
            "solved_diff".into(),
            json!(round_digits(
                mean_values(all_diffs.into_iter().map(Some)).unwrap_or(0.0),
                3
            )),
        );
        pair.insert(
            "solved_diff_ci95".into(),
            bootstrap_ci(&diff, 2000, 0)
                .map(|ci| json!(ci))
                .unwrap_or(Value::Null),
        );
        pair.insert("both_solved".into(), json!(both.len() as i64));
        pair.insert(
            "median_tte_diff_s".into(),
            if both.is_empty() {
                Value::Null
            } else {
                json!(round_digits(pct(&both, 0.5).unwrap_or(0.0), 2))
            },
        );
        paired.insert(engine.clone(), Value::Object(pair));
    }

    let mut out = Map::new();
    out.insert("engines".into(), Value::Object(engines));
    out.insert("paired".into(), Value::Object(paired));
    out.insert("coverage_failures".into(), coverage_failures(rows, qs));
    out.insert("evidence_audit".into(), crate::evidence::audit(rows, qs));
    Value::Object(out)
}

const MARKDOWN_COLUMNS: [(&str, &str); 14] = [
    ("n", "n"),
    ("solved", "solved"),
    ("solved_snippets", "snippets only"),
    ("tte_p50_s", "TTE p50 s"),
    ("tte_p90_s", "TTE p90 s"),
    ("time_s", "mean s"),
    ("calls", "calls"),
    ("tokens", "~tokens"),
    ("top3_precision", "P@3"),
    ("authority_top3", "authority@3"),
    ("fresh_365d_top3", "fresh@3"),
    ("dated_top3", "dated@3"),
    ("error", "errors"),
    ("no_results", "empty"),
];

fn meta_str(meta: &Value, key: &str, default: &str) -> String {
    match meta.get(key) {
        Some(value) => py_str(value),
        None => default.to_string(),
    }
}

pub fn markdown(summary: &Value, meta: &Value) -> String {
    let cell = |value: Option<&Value>| match value {
        None | Some(Value::Null) => "-".to_string(),
        Some(value) => py_str(value),
    };
    let reads = if meta.get("fetches").and_then(Value::as_f64) == Some(1.0) {
        "fetch"
    } else {
        "fetches"
    };
    let mut lines = vec![
        format!("# Agent benchmark {}", meta_str(meta, "started", "")),
        String::new(),
        format!(
            "Query set {}, top_k {}, up to {} {} of {} tokens. TTE = time to useful evidence (solved queries only).",
            meta_str(meta, "set_hash", "None"),
            meta_str(meta, "top_k", "None"),
            meta_str(meta, "fetches", "None"),
            reads,
            meta_str(meta, "fetch_tokens", "None")
        ),
        String::new(),
    ];
    if let Some(pages) = meta.get("inline_pages") {
        lines[2] = format!(
            "Query set {}, top_k {}, one web_search with up to {pages} inline pages sharing {} tokens. TTE is the full call time for a matching response.",
            meta_str(meta, "set_hash", "None"),
            meta_str(meta, "top_k", "None"),
            meta_str(meta, "fetch_tokens", "None")
        );
        let c = &summary["inline_pages"]["all"];
        lines.push(format!(
            "Of {} queries, {} have a contextual candidate in the previews and {} have one after including focused page bodies ({} additional). Both views use the same response. No separate web_fetch calls.",
            c["queries"], c["preview_candidate"], c["any_candidate"], c["page_only"]
        ));
        lines.push(String::new());
    }
    if meta["fixed_fetches"] == true {
        lines.push("Fixed fetch budget. Reads continue after the first pattern match. Calls, errors and total time include those reads. TTE still records the first match.".into());
        lines.push(String::new());
    }
    let engines = summary
        .get("engines")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut keys: BTreeSet<String> = BTreeSet::new();
    for detail in engines.values() {
        if let Some(map) = detail.as_object() {
            for key in map.keys() {
                keys.insert(key.clone());
            }
        }
    }
    let mut keys: Vec<String> = keys.into_iter().collect();
    keys.sort_by(|a, b| (a != "all", a.as_str()).cmp(&(b != "all", b.as_str())));
    for key in keys {
        lines.push(format!("## {key}"));
        lines.push(String::new());
        lines.push(format!(
            "| engine | {} |",
            MARKDOWN_COLUMNS
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        lines.push("|---".repeat(MARKDOWN_COLUMNS.len() + 1) + "|");
        for (engine, detail) in &engines {
            if let Some(row) = detail.get(&key).and_then(Value::as_object) {
                let cells: Vec<String> = MARKDOWN_COLUMNS
                    .iter()
                    .map(|(column, _)| cell(row.get(*column)))
                    .collect();
                lines.push(format!("| {engine} | {} |", cells.join(" | ")));
            }
        }
        lines.push(String::new());
    }
    lines.push("## Uncertainty and pairs".to_string());
    lines.push(String::new());
    let context_tokens = meta.get("context_tokens");
    for (engine, detail) in &engines {
        let ci = detail
            .get("all")
            .and_then(|all| all.get("solved_ci95"))
            .cloned()
            .unwrap_or(Value::Null);
        let context = context_tokens
            .and_then(|tokens| tokens.get(engine))
            .map(py_str)
            .unwrap_or_else(|| "n/a".to_string());
        lines.push(format!(
            "- {engine}: solved 95% CI {}; context cost of tool list ~{context} tokens (not in ~tokens)",
            py_str(&ci)
        ));
    }
    if let Some(paired) = summary.get("paired").and_then(Value::as_object) {
        for (engine, pair) in paired {
            let n = pair.get("n").map(py_str).unwrap_or_default();
            let solved_diff = pair.get("solved_diff").map(py_str).unwrap_or_default();
            let ci = pair
                .get("solved_diff_ci95")
                .map(py_str)
                .unwrap_or_else(|| "None".to_string());
            let only_base = pair
                .get("only_baseline_solved")
                .map(py_str)
                .unwrap_or_default();
            let only_other = pair
                .get("only_other_solved")
                .map(py_str)
                .unwrap_or_default();
            let median = pair
                .get("median_tte_diff_s")
                .map(py_str)
                .unwrap_or_else(|| "None".to_string());
            let both = pair.get("both_solved").map(py_str).unwrap_or_default();
            lines.push(format!(
                "- {} vs {engine} on {n} shared queries: solved diff {solved_diff} (CI {ci}), only baseline {only_base}, only {engine} {only_other}, median TTE diff {median} s on {both}",
                meta_str(meta, "baseline", "None")
            ));
        }
    }
    lines.push(String::new());
    if let Some(by_engine) = summary
        .get("coverage_failures")
        .and_then(|value| value.get("by_engine"))
        .and_then(Value::as_object)
    {
        lines.push("## Coverage failures".to_string());
        lines.push(String::new());
        lines.push(
            "Unsolved rows only, one primary cause per row. `warnings` counts unsolved rows with saved search warnings."
                .to_string(),
        );
        lines.push(String::new());
        lines.push("| engine | lang | n | solved | unsolved | warnings | causes |".to_string());
        lines.push("|---|---|---|---|---|---|---|".to_string());
        for (engine, data) in by_engine {
            let Some(map) = data.as_object() else {
                continue;
            };
            let mut groups: Vec<(String, &Value)> = vec![("all".to_string(), data)];
            if let Some(by_lang) = map.get("by_lang").and_then(Value::as_object) {
                for (lang, group) in by_lang {
                    groups.push((lang.clone(), group));
                }
            }
            for (lang, group) in groups {
                let n = group.get("n").and_then(Value::as_u64).unwrap_or(0);
                let unsolved = group.get("unsolved").and_then(Value::as_u64).unwrap_or(0);
                let warnings = group
                    .get("with_warnings")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let solved_rate = if n == 0 {
                    "-".to_string()
                } else {
                    py_str(&json!(round_digits((n - unsolved) as f64 / n as f64, 3)))
                };
                let causes = group.get("causes").and_then(Value::as_object);
                let causes = match causes {
                    None => "-".to_string(),
                    Some(causes) => {
                        let parts: Vec<String> = CAUSES
                            .iter()
                            .filter_map(|name| {
                                let count = causes.get(*name).and_then(Value::as_u64)?;
                                (count > 0).then(|| format!("{name}={count}"))
                            })
                            .collect();
                        if parts.is_empty() {
                            "-".to_string()
                        } else {
                            parts.join(", ")
                        }
                    }
                };
                lines.push(format!(
                    "| {engine} | {lang} | {n} | {solved_rate} | {unsolved} | {warnings} | {causes} |"
                ));
            }
        }
        lines.push(String::new());
    }
    crate::evidence::append_markdown(&mut lines, &summary["evidence_audit"]);
    lines.push(
        "Solved is a regex proxy, not a judged answer. See docs/BENCHMARK.md before quoting numbers."
            .to_string(),
    );
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset;

    #[test]
    fn dates_match_python_cases() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        assert_eq!(
            newest_date("Oct. 7, 2024 and 3 March 2025, 2030-01-01", today),
            NaiveDate::from_ymd_opt(2025, 3, 3)
        );
        assert_eq!(newest_date("no date", today), None);
        assert_eq!(
            newest_date("published 2024-02-29", today),
            NaiveDate::from_ymd_opt(2024, 2, 29)
        );
        assert_eq!(newest_date("2025-02-30", today), None);
    }

    #[test]
    fn paired_intervals_keep_translations_together() {
        assert_eq!(paired_rate_interval(&[], 3), None);
        assert_eq!(paired_rate_interval(&[(0, 0)], 3), None);
        assert_eq!(
            paired_rate_interval(&[(-6, 6), (6, 6)], 3),
            Some([-1.0, 1.0])
        );
        assert_eq!(paired_rate_interval(&[(1, 2), (3, 6)], 3), Some([0.5, 0.5]));
    }

    #[test]
    fn bootstrap_matches_python_synthetic() {
        let mut by = BTreeMap::new();
        by.insert(1, vec![0.0, 1.0]);
        by.insert(2, vec![0.0]);
        by.insert(3, vec![1.0, 1.0]);
        by.insert(4, vec![0.0, 0.0]);
        by.insert(5, vec![1.0]);
        by.insert(6, vec![0.0]);
        by.insert(7, vec![1.0, 0.0]);
        by.insert(8, vec![1.0, 1.0]);
        by.insert(9, vec![0.0, 1.0]);
        by.insert(10, vec![1.0]);
        assert_eq!(bootstrap_ci(&by, 2000, 0), Some(vec![0.312, 0.8]));
    }

    #[test]
    fn score_row_matches_python_example() {
        let q = Query {
            id: "x".into(),
            intent: 1,
            lang: "en".into(),
            cat: "fact".into(),
            query: "q".into(),
            evidence: vec!["6379".into(), "redis".into()],
            domains: vec!["redis.io".into()],
            fresh: false,
        };
        let row = json!({
            "qid": "x", "engine": "e", "date": "2026-12-16", "calls": 2, "tokens": 50,
            "time_s": 1.5,
            "results": [
                {"title": "Redis", "url": "https://redis.io/docs", "snippet": "default port 6379", "date": null},
                {"title": "Wiki", "url": "https://en.wikipedia.org/wiki/Redis", "snippet": "redis", "date": "2025-01-02"},
                {"title": "Other", "url": "https://pinterest.com/x", "snippet": "nothing", "date": "2020-01-01"}
            ],
            "fetched": [], "errors": [],
            "evidence_at": {"via": "snippet", "url": "https://redis.io/docs", "s": 1.0, "calls": 1, "tokens": 25}
        });
        let score = score_row(&q, &row);
        assert_eq!(score["solved"], json!(1.0));
        assert_eq!(score["solved_snippets"], json!(1.0));
        assert_eq!(score["top3_precision"], json!(2.0 / 3.0));
        assert_eq!(score["low_quality_top3"], json!(1.0 / 3.0));
        assert_eq!(score["distinct_domains_top3"], json!(3.0));
        assert_eq!(score["dated_top3"], Value::Null);
    }

    #[test]
    fn summarize_adds_coverage_failures_by_language_without_changing_metrics() {
        let suite = dataset::agents_suite();
        let qs: HashMap<String, Query> = suite
            .queries
            .into_iter()
            .filter(|q| q.id == "017-en" || q.id == "017-es")
            .map(|q| (q.id.clone(), q))
            .collect();
        let legacy_en = json!({
            "qid": "017-en", "engine": "pirgano", "date": "2026-12-16",
            "calls": 1, "tokens": 20, "time_s": 1.0,
            "results": [{"title": "x", "url": "https://example.com", "snippet": "no", "date": null}],
            "fetched": [], "errors": [], "evidence_at": null
        });
        let warned_es = json!({
            "qid": "017-es", "engine": "pirgano", "date": "2026-12-16",
            "calls": 1, "tokens": 20, "time_s": 1.0,
            "results": [],
            "fetched": [], "errors": [],
            "warnings": ["degraded providers: mojeek; coverage may be partial, retry later"],
            "evidence_at": null
        });
        let summary = summarize(&[legacy_en, warned_es], &qs, "pirgano");
        assert_eq!(summary["engines"]["pirgano"]["all"]["solved"], json!(0.0));
        assert_eq!(summary["engines"]["pirgano"]["all"]["n"], json!(2));
        assert_eq!(
            summary["engines"]["pirgano"]["lang:en"]["solved"],
            json!(0.0)
        );
        assert_eq!(
            summary["engines"]["pirgano"]["lang:es"]["solved"],
            json!(0.0)
        );
        let failures = &summary["coverage_failures"]["by_engine"]["pirgano"];
        assert_eq!(failures["n"], json!(2));
        assert_eq!(failures["unsolved"], json!(2));
        assert_eq!(failures["with_warnings"], json!(1));
        assert_eq!(failures["causes"]["degraded_providers"], json!(1));
        assert_eq!(failures["causes"]["evidence_miss"], json!(1));
        assert_eq!(
            failures["by_lang"]["en"]["causes"]["evidence_miss"],
            json!(1)
        );
        assert_eq!(
            failures["by_lang"]["es"]["causes"]["degraded_providers"],
            json!(1)
        );
        let text = markdown(&summary, &json!({"baseline": "pirgano"}));
        assert!(text.contains("## Coverage failures"));
        assert!(text.contains("| pirgano | en | 1 | 0.0 | 1 | 0 | evidence_miss=1 |"));
        assert!(text.contains("| pirgano | es | 1 | 0.0 | 1 | 1 | degraded_providers=1 |"));
    }

    #[test]
    fn summarize_and_markdown_match_python_fake_example() {
        let q = dataset::agents_suite()
            .queries
            .into_iter()
            .find(|q| q.id == "017-en")
            .unwrap();
        let row = json!({
            "qid": "017-en", "engine": "fake", "date": "2026-12-16", "calls": 3, "tokens": 30,
            "time_s": 3.0,
            "results": [
                {"title": "a", "url": "https://a.org", "snippet": "no", "date": null},
                {"title": "b", "url": "https://b.org", "snippet": "no", "date": null}
            ],
            "fetched": [{"url": "https://b.org", "text": "the answer is 6379 in redis"}],
            "errors": ["fetch: blocked"],
            "evidence_at": {"via": "fetch", "url": "https://b.org", "s": 3.0, "calls": 3, "tokens": 30}
        });
        let other = {
            let mut value = row.clone();
            value["engine"] = json!("other");
            value["evidence_at"] = Value::Null;
            value
        };
        let mut qs = HashMap::new();
        qs.insert("017-en".to_string(), q);
        let summary = summarize(&[row, other], &qs, "fake");
        assert_eq!(summary["engines"]["fake"]["all"]["solved"], json!(1.0));
        assert_eq!(summary["paired"]["other"]["only_baseline_solved"], json!(1));
        let text = markdown(&summary, &json!({"baseline": "fake"}));
        assert!(text.contains("| fake | 1 | 1.0 | 0.0 | 3.0 | 3.0 | 3.0 | 3.0 | 30.0 | 0.0 | 0.0 | - | - | 1.0 | 0.0 |"));
        assert!(text.contains("- fake vs other on 1 shared queries: solved diff 1.0 (CI None), only baseline 1, only other 0, median TTE diff None s on 0"));
        assert!(text.contains(
            "Query set None, top_k None, up to None fetches of None tokens. TTE = time to useful evidence (solved queries only)."
        ));
    }
}
