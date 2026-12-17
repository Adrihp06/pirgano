use crate::fixtures::{Doc, FIELDS, Fixtures, Scenario};
use crate::util::{canonical_json, format_bytes, format_kib, value_f64, value_str};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, PartialEq)]
pub struct ScoreResult {
    pub complete: bool,
    pub rows_expected: usize,
    pub rows_found: usize,
    pub unknown_rows: usize,
    pub fields_ok: usize,
    pub fields_total: usize,
    pub titles_ok: usize,
    pub titles_expected: usize,
}

impl ScoreResult {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("complete".into(), Value::Bool(self.complete));
        map.insert(
            "rows_expected".into(),
            Value::from(self.rows_expected as u64),
        );
        map.insert("rows_found".into(), Value::from(self.rows_found as u64));
        map.insert("unknown_rows".into(), Value::from(self.unknown_rows as u64));
        map.insert("fields_ok".into(), Value::from(self.fields_ok as u64));
        map.insert("fields_total".into(), Value::from(self.fields_total as u64));
        map.insert("titles_ok".into(), Value::from(self.titles_ok as u64));
        map.insert(
            "titles_expected".into(),
            Value::from(self.titles_expected as u64),
        );
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoverageResult {
    pub coverage_num: usize,
    pub coverage_den: usize,
    pub coverage: Option<f64>,
    pub texts_found: usize,
    pub texts_expected: usize,
}

impl CoverageResult {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("coverage_num".into(), Value::from(self.coverage_num as u64));
        map.insert("coverage_den".into(), Value::from(self.coverage_den as u64));
        map.insert(
            "coverage".into(),
            self.coverage.map(Value::from).unwrap_or(Value::Null),
        );
        map.insert("texts_found".into(), Value::from(self.texts_found as u64));
        map.insert(
            "texts_expected".into(),
            Value::from(self.texts_expected as u64),
        );
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PayloadMetrics {
    pub payload_chars: usize,
    pub payload_bytes: usize,
    pub tokens_est: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub n: usize,
    pub median: f64,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    pub p90: f64,
}

impl Stats {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("n".into(), Value::from(self.n as u64));
        map.insert("median".into(), Value::from(self.median));
        map.insert("mean".into(), Value::from(self.mean));
        map.insert("min".into(), Value::from(self.min));
        map.insert("max".into(), Value::from(self.max));
        map.insert("p90".into(), Value::from(self.p90));
        Value::Object(map)
    }
}

pub fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn row_regex() -> &'static Regex {
    static ROW: OnceLock<Regex> = OnceLock::new();
    ROW.get_or_init(|| Regex::new(r"BOE-B-\d{4}-(\d+)\.pdf").unwrap())
}

fn find_doc_id(text: &str) -> Option<String> {
    row_regex()
        .captures(text)
        .and_then(|found| found.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn row_key(row: &Map<String, Value>) -> Option<String> {
    let pdf = row
        .get("pdf")
        .map(|value| match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    if let Some(doc_id) = find_doc_id(&pdf) {
        return Some(doc_id);
    }
    let source = row
        .get("_source")
        .map(|value| match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    find_doc_id(&source)
}

fn rows_of(result: &Value) -> Vec<Value> {
    result
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn score_result(
    fixtures: &Fixtures,
    scenario: &Scenario,
    result: Option<&Value>,
) -> Option<ScoreResult> {
    let result = result?;
    if !result.is_object() {
        return None;
    }
    let rows = rows_of(result);
    let mut by_id: HashMap<String, &Map<String, Value>> = HashMap::new();
    let mut unknown = 0usize;
    for row in &rows {
        let Some(object) = row.as_object() else {
            unknown += 1;
            continue;
        };
        let Some(doc_id) = row_key(object) else {
            unknown += 1;
            continue;
        };
        if scenario.documents.contains(&doc_id) && !by_id.contains_key(&doc_id) {
            by_id.insert(doc_id, object);
        } else {
            unknown += 1;
        }
    }
    let mut fields_ok = 0usize;
    let mut titles_ok = 0usize;
    for doc_id in &scenario.documents {
        let Some(doc) = fixtures.doc(doc_id) else {
            continue;
        };
        let Some(row) = by_id.get(doc_id) else {
            continue;
        };
        for field in FIELDS {
            if row.get(field).and_then(Value::as_str) == doc.fields.get(field).map(String::as_str) {
                fields_ok += 1;
            }
        }
        if scenario.expect_title {
            let actual = row
                .get("titulo")
                .and_then(Value::as_str)
                .map(collapse)
                .unwrap_or_default();
            if actual == collapse(&doc.title) {
                titles_ok += 1;
            }
        }
    }
    let fields_total = scenario.documents.len() * FIELDS.len();
    let titles_total = if scenario.expect_title {
        scenario.documents.len()
    } else {
        0
    };
    let rows_found = by_id.len();
    let complete = rows_found == scenario.documents.len()
        && unknown == 0
        && fields_ok == fields_total
        && (titles_total == 0 || titles_ok == titles_total);
    Some(ScoreResult {
        complete,
        rows_expected: scenario.documents.len(),
        rows_found,
        unknown_rows: unknown,
        fields_ok,
        fields_total,
        titles_ok,
        titles_expected: titles_total,
    })
}

fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ſ' => out.push('s'),
            'ς' => out.push('σ'),
            'µ' => out.push('μ'),
            'İ' => out.push_str("i\u{307}"),
            other => {
                for lower in other.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

pub type Gram = [String; 5];

pub fn grams(text: &str) -> HashMap<Gram, usize> {
    static WORD: OnceLock<Regex> = OnceLock::new();
    let word_re = WORD.get_or_init(|| Regex::new(r"\w+").unwrap());
    let normalized: String = text.nfkc().collect();
    let folded = casefold(&normalized);
    let words: Vec<String> = word_re
        .find_iter(&folded)
        .map(|found| found.as_str().to_string())
        .collect();
    let mut counts = HashMap::new();
    if words.len() >= 5 {
        for window in words.windows(5) {
            let key: Gram = [
                window[0].clone(),
                window[1].clone(),
                window[2].clone(),
                window[3].clone(),
                window[4].clone(),
            ];
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

pub fn total_grams(counts: &HashMap<Gram, usize>) -> usize {
    counts.values().sum()
}

pub fn overlap(reference: &HashMap<Gram, usize>, candidate: &HashMap<Gram, usize>) -> usize {
    reference
        .iter()
        .map(|(gram, count)| (*count).min(candidate.get(gram).copied().unwrap_or(0)))
        .sum()
}

pub fn coverage(
    result: Option<&Value>,
    fixtures: &Fixtures,
    scenario: &Scenario,
) -> Option<CoverageResult> {
    let result = result?;
    if !result.is_object() {
        return None;
    }
    let rows = rows_of(result);
    let mut by_id: HashMap<String, &Map<String, Value>> = HashMap::new();
    for row in &rows {
        let Some(object) = row.as_object() else {
            continue;
        };
        if let Some(doc_id) = row_key(object) {
            by_id.entry(doc_id).or_insert(object);
        }
    }
    let mut numerator = 0usize;
    let mut denominator = 0usize;
    let mut texts = 0usize;
    for doc_id in &scenario.documents {
        let Some(doc) = fixtures.doc(doc_id) else {
            continue;
        };
        let reference = grams(&doc.body_text);
        denominator += total_grams(&reference);
        let text = by_id
            .get(doc_id)
            .and_then(|row| row.get("_pdf_text"))
            .map(|value| match value {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        if !text.is_empty() {
            texts += 1;
        }
        let candidate = grams(&text);
        numerator += overlap(&reference, &candidate);
    }
    Some(CoverageResult {
        coverage_num: numerator,
        coverage_den: denominator,
        coverage: if denominator > 0 {
            Some(numerator as f64 / denominator as f64)
        } else {
            None
        },
        texts_found: texts,
        texts_expected: scenario.documents.len(),
    })
}

pub fn quality_value(score: &ScoreResult, coverage_result: Option<&CoverageResult>) -> Value {
    let mut value = score.to_json();
    if let (Some(object), Some(coverage_result)) = (value.as_object_mut(), coverage_result)
        && let Value::Object(extra) = coverage_result.to_json()
    {
        for (key, item) in extra {
            object.insert(key, item);
        }
    }
    value
}

pub fn payload_metrics(result: &Value) -> PayloadMetrics {
    let text = canonical_json(result).unwrap_or_else(|_| "null".into());
    let payload_chars = text.chars().count();
    PayloadMetrics {
        payload_chars,
        payload_bytes: text.len(),
        tokens_est: payload_chars / 4,
    }
}

pub fn stats(values: &[Option<f64>]) -> Option<Stats> {
    let mut clean: Vec<f64> = values
        .iter()
        .filter_map(|value| *value)
        .filter(|value| !value.is_nan())
        .collect();
    if clean.is_empty() {
        return None;
    }
    clean.sort_by(|a, b| a.total_cmp(b));
    let n = clean.len();
    let median = if n % 2 == 1 {
        clean[n / 2]
    } else {
        (clean[n / 2 - 1] + clean[n / 2]) / 2.0
    };
    let mean = clean.iter().sum::<f64>() / n as f64;
    let p90_index = ((9 * n).div_ceil(10) - 1).min(n - 1);
    Some(Stats {
        n,
        median,
        mean,
        min: clean[0],
        max: clean[n - 1],
        p90: clean[p90_index],
    })
}

fn row_ok(row: &Value) -> bool {
    row.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

pub fn summarize_rows(rows: &[Value]) -> Value {
    if rows.is_empty() {
        return Value::Null;
    }
    let ok_rows: Vec<&Value> = rows.iter().filter(|row| row_ok(row)).collect();
    let mut map = Map::new();
    map.insert("n".into(), Value::from(rows.len() as u64));
    map.insert(
        "ok_rate".into(),
        Value::from(ok_rows.len() as f64 / rows.len() as f64),
    );
    let seconds: Vec<Option<f64>> = rows.iter().map(|row| value_f64(row, "seconds")).collect();
    map.insert(
        "seconds".into(),
        stats(&seconds).map_or(Value::Null, |value| value.to_json()),
    );
    let cpu: Vec<Option<f64>> = ok_rows.iter().map(|row| value_f64(row, "cpu_s")).collect();
    map.insert(
        "cpu_s".into(),
        stats(&cpu).map_or(Value::Null, |value| value.to_json()),
    );
    let peak: Vec<Option<f64>> = ok_rows
        .iter()
        .map(|row| value_f64(row, "peak_pss_kib"))
        .collect();
    map.insert(
        "peak_pss_kib".into(),
        stats(&peak).map_or(Value::Null, |value| value.to_json()),
    );
    let pss: Vec<Option<f64>> = ok_rows
        .iter()
        .map(|row| value_f64(row, "pss_kib"))
        .collect();
    map.insert(
        "pss_kib".into(),
        stats(&pss).map_or(Value::Null, |value| value.to_json()),
    );
    let payload: Vec<Option<f64>> = ok_rows
        .iter()
        .map(|row| value_f64(row, "payload_bytes"))
        .collect();
    map.insert(
        "payload_bytes".into(),
        stats(&payload).map_or(Value::Null, |value| value.to_json()),
    );
    let tokens: Vec<Option<f64>> = ok_rows
        .iter()
        .map(|row| value_f64(row, "tokens_est"))
        .collect();
    map.insert(
        "tokens_est".into(),
        stats(&tokens).map_or(Value::Null, |value| value.to_json()),
    );
    Value::Object(map)
}

fn score_field(quality: &Map<String, Value>, key: &str) -> u64 {
    match quality.get(key) {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(Value::String(text)) => text.parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn summarize_quality(rows: &[Value]) -> Value {
    if rows.is_empty() {
        return Value::Null;
    }
    let mut total = Map::new();
    total.insert("scenarios".into(), Value::from(rows.len() as u64));
    let keys = [
        "rows_found",
        "rows_expected",
        "unknown_rows",
        "fields_ok",
        "fields_total",
        "titles_ok",
        "titles_expected",
        "coverage_num",
        "coverage_den",
        "texts_found",
        "texts_expected",
    ];
    let mut sums: HashMap<&str, u64> = keys.iter().map(|key| (*key, 0)).collect();
    let mut complete_scenarios = 0u64;
    for row in rows {
        let quality = row.get("quality").and_then(Value::as_object);
        if let Some(quality) = quality {
            for key in keys {
                *sums.get_mut(key).unwrap() += score_field(quality, key);
            }
            if quality
                .get("complete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                complete_scenarios += 1;
            }
        }
    }
    total.insert("rows_found".into(), Value::from(sums["rows_found"]));
    total.insert("rows_expected".into(), Value::from(sums["rows_expected"]));
    total.insert("unknown_rows".into(), Value::from(sums["unknown_rows"]));
    total.insert("fields_ok".into(), Value::from(sums["fields_ok"]));
    total.insert("fields_total".into(), Value::from(sums["fields_total"]));
    total.insert("titles_ok".into(), Value::from(sums["titles_ok"]));
    total.insert(
        "titles_expected".into(),
        Value::from(sums["titles_expected"]),
    );
    total.insert("complete_scenarios".into(), Value::from(complete_scenarios));
    total.insert("coverage_num".into(), Value::from(sums["coverage_num"]));
    total.insert("coverage_den".into(), Value::from(sums["coverage_den"]));
    total.insert("texts_found".into(), Value::from(sums["texts_found"]));
    total.insert("texts_expected".into(), Value::from(sums["texts_expected"]));
    let denominator = sums["coverage_den"];
    total.insert(
        "coverage".into(),
        if denominator > 0 {
            Value::from(sums["coverage_num"] as f64 / denominator as f64)
        } else {
            Value::Null
        },
    );
    Value::Object(total)
}

fn stats_median(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(|stats| stats.get("median"))
        .and_then(Value::as_f64)
}

pub fn summary_markdown(meta: &Value, metrics: &Value) -> String {
    let mut lines = vec!["# Document benchmark summary".to_string(), String::new()];
    let settings = meta.get("settings").cloned().unwrap_or(Value::Null);
    let finished = value_str(meta, "finished_utc").unwrap_or("");
    let seed = settings.get("seed").cloned().unwrap_or(Value::Null);
    let cold_rounds = settings.get("cold_rounds").cloned().unwrap_or(Value::Null);
    let warm_rounds = settings.get("warm_rounds").cloned().unwrap_or(Value::Null);
    let warmup = settings.get("warmup").cloned().unwrap_or(Value::Null);
    lines.push(format!(
        "Generated {finished} · seed {seed} · cold rounds {cold_rounds} · warm rounds {warm_rounds} · warmup {warmup}"
    ));
    lines.push(String::new());
    lines.push("## Engine footprint and startup".into());
    lines.push(String::new());
    lines.push("| Engine | Footprint | Startup s | Context tokens |".into());
    lines.push("|---|---:|---:|---:|".into());
    let engines = metrics
        .get("engines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for engine in &engines {
        let name = value_str(engine, "name").unwrap_or("");
        let footprint = format_bytes(engine.get("footprint_bytes").and_then(Value::as_f64));
        let startup = engine.get("startup_s").and_then(Value::as_f64);
        let context = engine
            .get("context_tokens_est")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "n/a".into());
        match startup {
            Some(value) => lines.push(format!("| {name} | {footprint} | {value:.3} | {context} |")),
            None => lines.push(format!("| {name} | {footprint} | n/a | {context} |")),
        }
    }
    lines.push(String::new());
    lines.push("## Cold: fresh process per request".into());
    lines.push(String::new());
    lines.push(
        "| Engine | n | ok | median s | p90 s | CPU s | peak PSS | payload | tokens |".into(),
    );
    lines.push("|---|---:|---:|---:|---:|---:|---:|---:|---:|".into());
    for engine in &engines {
        let Some(cold) = engine.get("cold").filter(|value| !value.is_null()) else {
            continue;
        };
        let name = value_str(engine, "name").unwrap_or("");
        let n = cold.get("n").and_then(Value::as_u64).unwrap_or(0);
        let ok_rate = cold.get("ok_rate").and_then(Value::as_f64).unwrap_or(0.0);
        let seconds = stats_median(cold, "seconds").unwrap_or(0.0);
        let p90 = cold
            .get("seconds")
            .and_then(|value| value.get("p90"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let cpu = stats_median(cold, "cpu_s").unwrap_or(0.0);
        let peak = cold
            .get("peak_pss_kib")
            .and_then(|value| value.get("median"))
            .and_then(Value::as_f64);
        let payload = cold
            .get("payload_bytes")
            .and_then(|value| value.get("median"))
            .and_then(Value::as_f64);
        let tokens = cold
            .get("tokens_est")
            .and_then(|value| value.get("median"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        lines.push(format!(
            "| {name} | {n} | {:.0}% | {seconds:.3} | {p90:.3} | {cpu:.3} | {} | {} | {tokens:.0} |",
            ok_rate * 100.0,
            format_kib(peak),
            format_bytes(payload)
        ));
    }
    lines.push(String::new());
    lines.push("## Warm: persistent process".into());
    lines.push(String::new());
    lines.push(
        "| Engine | n | ok | median s | p90 s | CPU s | working PSS | payload | tokens |".into(),
    );
    lines.push("|---|---:|---:|---:|---:|---:|---:|---:|---:|".into());
    for engine in &engines {
        let Some(warm) = engine.get("warm").filter(|value| !value.is_null()) else {
            continue;
        };
        let name = value_str(engine, "name").unwrap_or("");
        let n = warm.get("n").and_then(Value::as_u64).unwrap_or(0);
        let ok_rate = warm.get("ok_rate").and_then(Value::as_f64).unwrap_or(0.0);
        let seconds = stats_median(warm, "seconds").unwrap_or(0.0);
        let p90 = warm
            .get("seconds")
            .and_then(|value| value.get("p90"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let cpu = stats_median(warm, "cpu_s").unwrap_or(0.0);
        let working = engine.get("working_peak_pss_kib").and_then(Value::as_f64);
        let payload = warm
            .get("payload_bytes")
            .and_then(|value| value.get("median"))
            .and_then(Value::as_f64);
        let tokens = warm
            .get("tokens_est")
            .and_then(|value| value.get("median"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        lines.push(format!(
            "| {name} | {n} | {:.0}% | {seconds:.3} | {p90:.3} | {cpu:.3} | {} | {} | {tokens:.0} |",
            ok_rate * 100.0,
            format_kib(working),
            format_bytes(payload)
        ));
    }
    lines.push(String::new());
    lines.push("## Quality".into());
    lines.push(String::new());
    lines.push("| Engine | complete | rows | fields | titles | coverage |".into());
    lines.push("|---|---:|---:|---:|---:|---:|".into());
    for engine in &engines {
        let Some(quality) = engine.get("quality").filter(|value| !value.is_null()) else {
            continue;
        };
        let name = value_str(engine, "name").unwrap_or("");
        let complete = quality
            .get("complete_scenarios")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let scenarios = quality
            .get("scenarios")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rows_found = quality
            .get("rows_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rows_expected = quality
            .get("rows_expected")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let fields_ok = quality
            .get("fields_ok")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let fields_total = quality
            .get("fields_total")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let titles_ok = quality
            .get("titles_ok")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let titles_expected = quality
            .get("titles_expected")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let coverage = quality.get("coverage").and_then(Value::as_f64);
        let coverage_text = coverage
            .map(|value| format!("{:.2}%", value * 100.0))
            .unwrap_or_else(|| "n/a".into());
        lines.push(format!(
            "| {name} | {complete}/{scenarios} | {rows_found}/{rows_expected} | {fields_ok}/{fields_total} | {titles_ok}/{titles_expected} | {coverage_text} |"
        ));
    }
    lines.push(String::new());
    if let Some(warnings) = meta.get("warnings").and_then(Value::as_array)
        && !warnings.is_empty()
    {
        lines.push("## Warnings".into());
        lines.push(String::new());
        for warning in warnings {
            if let Some(text) = warning.as_str() {
                lines.push(format!("- {text}"));
            }
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

pub fn rotate<T: Clone>(items: &[T], seed: u64) -> Vec<T> {
    let mut out = items.to_vec();
    let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    };
    for index in (1..out.len()).rev() {
        let pick = (next() % (index as u64 + 1)) as usize;
        out.swap(index, pick);
    }
    out
}

pub fn doc_fields_for_test(doc: &Doc) -> Map<String, Value> {
    doc.fields
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{default_fixtures_dir, default_project_root, load_fixtures};
    use serde_json::json;

    fn repo_fixtures() -> Fixtures {
        let root = default_project_root();
        load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap()
    }

    fn pdf_row(doc: &Doc) -> Value {
        let mut row = serde_json::Map::new();
        row.insert(
            "pdf".into(),
            Value::String(format!("https://example.test/{}", doc.pdf)),
        );
        for (key, value) in &doc.fields {
            row.insert(key.clone(), Value::String(value.clone()));
        }
        Value::Object(row)
    }

    fn listing_row(doc: &Doc) -> Value {
        let mut row = pdf_row(doc).as_object().unwrap().clone();
        row.insert("titulo".into(), Value::String(doc.title.clone()));
        Value::Object(row)
    }

    #[test]
    fn pdf_and_listing_scoring() {
        let fixtures = repo_fixtures();
        let pdf_scenario = fixtures.scenario("pdf-33965").unwrap();
        let doc = fixtures.doc("33965").unwrap();
        let score = score_result(
            &fixtures,
            pdf_scenario,
            Some(&json!({"rows": [pdf_row(doc)]})),
        )
        .unwrap();
        assert!(score.complete);
        assert_eq!(score.fields_ok, 3);
        assert_eq!(score.titles_expected, 0);

        let list = fixtures.scenario("list-2026-09-29").unwrap();
        let rows: Vec<Value> = list
            .documents
            .iter()
            .map(|id| listing_row(fixtures.doc(id).unwrap()))
            .collect();
        let score = score_result(&fixtures, list, Some(&json!({"rows": rows}))).unwrap();
        assert!(score.complete);
        assert_eq!(score.titles_ok, 2);
    }

    #[test]
    fn wrong_field_and_unknown_row() {
        let fixtures = repo_fixtures();
        let scenario = fixtures.scenario("pdf-33965").unwrap();
        let doc = fixtures.doc("33965").unwrap();
        let mut row = pdf_row(doc);
        row["plazo"] = Value::String("never".into());
        let unknown = pdf_row(fixtures.doc("31534").unwrap());
        let score =
            score_result(&fixtures, scenario, Some(&json!({"rows": [row, unknown]}))).unwrap();
        assert!(!score.complete);
        assert_eq!(score.fields_ok, 2);
        assert_eq!(score.unknown_rows, 1);
    }

    #[test]
    fn coverage_self_and_empty() {
        let fixtures = repo_fixtures();
        let scenario = fixtures.scenario("pdf-33965").unwrap();
        let doc = fixtures.doc("33965").unwrap();
        let mut row = pdf_row(doc).as_object().unwrap().clone();
        row.insert("_pdf_text".into(), Value::String(doc.body_text.clone()));
        let result = coverage(Some(&json!({"rows": [row]})), &fixtures, scenario).unwrap();
        assert_eq!(result.coverage, Some(1.0));
        assert_eq!(result.texts_found, 1);
        let empty = coverage(Some(&json!({"rows": [pdf_row(doc)]})), &fixtures, scenario).unwrap();
        assert_eq!(empty.coverage_num, 0);
        assert_eq!(empty.texts_found, 0);
    }

    #[test]
    fn row_key_and_payload_metrics() {
        let mut row = Map::new();
        row.insert(
            "pdf".into(),
            Value::String("http://x/BOE-B-2026-31534.pdf".into()),
        );
        assert_eq!(row_key(&row).as_deref(), Some("31534"));
        let row = Map::new();
        assert_eq!(row_key(&row), None);
        let payload = json!({"rows": [{"a": 1}]});
        let text = canonical_json(&payload).unwrap();
        let metrics = payload_metrics(&payload);
        assert_eq!(metrics.payload_chars, text.chars().count());
        assert_eq!(metrics.payload_bytes, text.len());
        assert_eq!(metrics.tokens_est, text.chars().count() / 4);
    }

    #[test]
    fn stats_and_rotation() {
        let result = stats(&[Some(3.0), Some(1.0), Some(2.0), Some(4.0)]).unwrap();
        assert_eq!(result.median, 2.5);
        assert_eq!(result.min, 1.0);
        assert_eq!(result.max, 4.0);
        assert!(stats(&[]).is_none());
        assert_eq!(format_kib(Some(1024.0)), "1.0 MiB");
        let items = vec![1, 2, 3, 4, 5];
        let first = rotate(&items, 0);
        let second = rotate(&items, 0);
        assert_eq!(first, second);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(sorted, items);
    }
}
