//! Place discovery quality and speed benchmarks.

mod audit;
mod paired;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::engines::{EngineConfig, QueryEngine, isolated_env, make_engines};
use crate::http;
use crate::pyjson::{dumps, exact_sum_floats, py_float_repr, py_str, round_digits, round_int};
use crate::text::{casefold, host_of, is_latin, normalize_place};

pub const GOOD: f64 = 0.6;

pub fn search_query(place: &Value) -> String {
    let native = place
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut areas: Vec<String> = Vec::new();
    for key in ["official_area", "area"] {
        if let Some(items) = place.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(text) = item.as_str() {
                    areas.push(text.to_string());
                }
            }
        }
    }
    let native_areas = areas
        .iter()
        .any(|area| !area.trim().is_empty() && !is_latin(area));
    let (base, latin) = if !native.is_empty() && !is_latin(&native) && native_areas {
        (native.clone(), false)
    } else {
        let english = place
            .get("english_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let base = if !english.is_empty() && is_latin(english) {
            english.to_string()
        } else {
            native.clone()
        };
        let latin = is_latin(&base);
        (base, latin)
    };
    if base.is_empty() {
        return String::new();
    }
    let mut parts = vec![base.clone()];
    let mut seen = HashSet::new();
    seen.insert(casefold(&base));
    for item in &areas {
        let clean = item.trim();
        if !clean.is_empty() && is_latin(clean) == latin && !seen.contains(&casefold(clean)) {
            parts.push(clean.to_string());
            seen.insert(casefold(clean));
            if parts.len() >= 3 {
                break;
            }
        }
    }
    parts.join(" ").chars().take(200).collect()
}

pub fn locality_of(place: &Value, query: &str) -> Option<String> {
    let locality = place
        .get("address")
        .and_then(|address| address.get("locality"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !locality.is_empty() {
        return Some(locality.to_string());
    }
    let latin = is_latin(query);
    if let Some(areas) = place.get("area").and_then(Value::as_array) {
        for area in areas {
            if let Some(text) = area.as_str()
                && !text.trim().is_empty()
                && is_latin(text) == latin
            {
                return Some(text.trim().to_string());
            }
        }
    }
    None
}

fn load_jsonl(path: &Path, skip_blank: bool) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        if skip_blank && line.trim().is_empty() {
            continue;
        }
        let value: Value =
            serde_json::from_str(line).map_err(|error| format!("{}: {error}", path.display()))?;
        out.push(value);
    }
    Ok(out)
}

pub fn normalize(text: &str) -> String {
    normalize_place(text)
}

fn place_names(place: &Value) -> Vec<&str> {
    let mut names = Vec::new();
    if let Some(name) = place.get("name").and_then(Value::as_str) {
        names.push(name);
    }
    if let Some(name) = place.get("english_name").and_then(Value::as_str) {
        names.push(name);
    }
    if let Some(items) = place.get("all_names").and_then(Value::as_array) {
        for item in items {
            if let Some(name) = item.as_str() {
                names.push(name);
            }
        }
    }
    names
}

pub fn matches(place: &Value, hit: &Value) -> bool {
    let title = normalize(hit.get("title").and_then(Value::as_str).unwrap_or(""));
    let snippet = normalize(hit.get("snippet").and_then(Value::as_str).unwrap_or(""));
    for name in place_names(place) {
        if name.is_empty() {
            continue;
        }
        let alias = normalize(name);
        if !alias.is_empty() && (title.contains(&alias) || snippet.contains(&alias)) {
            return true;
        }
    }
    false
}

pub fn page(hit: &Value) -> bool {
    let host = host_of(hit.get("url").and_then(Value::as_str).unwrap_or(""));
    !["wikimedia.org", "wikidata.org", "openstreetmap.org"]
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceMetrics {
    pub name_at_3: bool,
    pub page_at_3: bool,
    pub page_first: bool,
    pub empty: bool,
}

pub fn metrics(place: &Value, hits: &[Value]) -> PlaceMetrics {
    let named: Vec<bool> = hits.iter().take(3).map(|hit| matches(place, hit)).collect();
    let pages: Vec<bool> = hits
        .iter()
        .take(3)
        .enumerate()
        .map(|(index, hit)| named[index] && page(hit))
        .collect();
    PlaceMetrics {
        name_at_3: named.iter().any(|value| *value),
        page_at_3: pages.iter().any(|value| *value),
        page_first: pages.first().copied().unwrap_or(false),
        empty: hits.is_empty(),
    }
}

pub fn report_places(places: &[Value], path: &Path) -> Result<Value, String> {
    quality_report(places, path, None)
}

fn quality_report(
    places: &[Value],
    path: &Path,
    mut extra: Option<&mut audit::Audit>,
) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
        rows.push(value);
    }
    if rows.len() != places.len() {
        return Err(format!(
            "Different sample count: {} rows for {} places",
            rows.len(),
            places.len()
        ));
    }
    let mut scores = Vec::new();
    for (i, (place, row)) in places.iter().zip(rows.iter()).enumerate() {
        let array = row
            .as_array()
            .ok_or_else(|| "row is not a JSON array".to_string())?;
        let query = array
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| "missing query in row".to_string())?;
        let hits = array
            .get(1)
            .and_then(Value::as_array)
            .ok_or_else(|| "missing hits in row".to_string())?;
        if query != search_query(place) {
            return Err(format!("Different sample order at row {}", i + 1));
        }
        let score = metrics(place, hits);
        if let Some(extra) = extra.as_deref_mut() {
            extra.observe(place, hits, score, i + 1)?;
        }
        scores.push(score);
    }
    let mut out = Map::new();
    out.insert("n".into(), json!(scores.len() as i64));
    out.insert(
        "name_at_3".into(),
        json!(scores.iter().filter(|s| s.name_at_3).count() as i64),
    );
    out.insert(
        "page_at_3".into(),
        json!(scores.iter().filter(|s| s.page_at_3).count() as i64),
    );
    out.insert(
        "page_first".into(),
        json!(scores.iter().filter(|s| s.page_first).count() as i64),
    );
    out.insert(
        "empty".into(),
        json!(scores.iter().filter(|s| s.empty).count() as i64),
    );
    if let Some(extra) = extra {
        out.insert("audit".into(), extra.report(places, text.as_bytes())?);
    }
    Ok(Value::Object(out))
}

fn free_port() -> Result<u16, String> {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|error| error.to_string())
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if start.elapsed() >= Duration::from_secs(5) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

struct ServerGuard {
    child: Option<Child>,
    log_path: PathBuf,
}

impl ServerGuard {
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            terminate(&mut child);
        }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn absolute_path(path: &Path) -> String {
    use std::path::Component;
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

/// bench_places_speed.pct picks an order statistic with Python's round(),
/// unlike bench_agents.pct which interpolates.
fn speed_pct(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = round_int(q * (sorted.len() - 1) as f64)
        .max(0)
        .min(sorted.len() as i64 - 1) as usize;
    sorted[index]
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

#[derive(Clone, Debug)]
pub struct PlacesSpeedOptions {
    pub bin: String,
    pub sample: PathBuf,
    pub n: i64,
    pub concurrency: i64,
    pub rate: f64,
    pub config: Option<PathBuf>,
    pub web_engines: bool,
    pub locality: bool,
    pub out: PathBuf,
    pub compare: Option<PathBuf>,
    pub keep_cache: bool,
}

fn ordered_counter_inc(counter: &mut Vec<(String, i64)>, key: &str) {
    if let Some((_, count)) = counter.iter_mut().find(|(name, _)| name == key) {
        *count += 1;
    } else {
        counter.push((key.to_string(), 1));
    }
}

fn counter_value(counter: &[(String, i64)]) -> Value {
    let mut map = Map::new();
    for (key, count) in counter {
        map.insert(key.clone(), json!(count));
    }
    Value::Object(map)
}

fn summarize_speed(rows: &[Value], opts: &PlacesSpeedOptions, wall: f64) -> Value {
    let latencies: Vec<f64> = rows
        .iter()
        .filter(|row| !truthy(row.get("error").unwrap_or(&Value::Null)))
        .filter_map(|row| row.get("latency_ms").and_then(Value::as_f64))
        .collect();
    let mut status: BTreeMap<String, Vec<(String, i64)>> = BTreeMap::new();
    let mut provider_latencies: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for row in rows {
        if let Some(stats) = row.get("provider_stats").and_then(Value::as_array) {
            for stat in stats {
                let provider = stat.get("provider").and_then(Value::as_str).unwrap_or("");
                let state = stat.get("status").and_then(Value::as_str).unwrap_or("");
                ordered_counter_inc(status.entry(provider.to_string()).or_default(), state);
                if state == "ok"
                    && let Some(latency) = stat.get("latency_ms").and_then(Value::as_f64)
                {
                    provider_latencies
                        .entry(provider.to_string())
                        .or_default()
                        .push(latency);
                }
            }
        }
    }
    let mut good_only_from: Vec<(String, i64)> = Vec::new();
    let mut places_good_only_from: Vec<(String, i64)> = Vec::new();
    for row in rows {
        if let Some(sources) = row.get("good_sources").and_then(Value::as_object) {
            for source_value in sources.values() {
                let source_list: Vec<&str> = source_value
                    .as_array()
                    .map(|items| items.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let providers: HashSet<&str> = source_list
                    .iter()
                    .map(|source| source.split(':').next().unwrap_or(""))
                    .collect();
                if providers.len() == 1 && !source_list.is_empty() {
                    let provider = source_list[0].split(':').next().unwrap_or("");
                    ordered_counter_inc(&mut good_only_from, provider);
                }
            }
        }
    }
    for row in rows {
        let mut providers: HashSet<&str> = HashSet::new();
        if let Some(sources) = row.get("good_sources").and_then(Value::as_object) {
            for source_value in sources.values() {
                if let Some(items) = source_value.as_array() {
                    for item in items {
                        if let Some(source) = item.as_str() {
                            providers.insert(source.split(':').next().unwrap_or(""));
                        }
                    }
                }
            }
        }
        if providers.len() == 1 {
            let provider = *providers.iter().next().expect("single provider");
            ordered_counter_inc(&mut places_good_only_from, provider);
        }
    }
    let mut providers_out = Map::new();
    for (provider, counts) in &status {
        let mut status_map = Map::new();
        for (state, count) in counts {
            status_map.insert(state.clone(), json!(count));
        }
        let provider_lat = provider_latencies
            .get(provider)
            .cloned()
            .unwrap_or_default();
        let mut detail = Map::new();
        detail.insert("status".into(), Value::Object(status_map));
        detail.insert(
            "ok_p50_ms".into(),
            json!(round_int(speed_pct(&provider_lat, 0.5))),
        );
        detail.insert(
            "ok_p90_ms".into(),
            json!(round_int(speed_pct(&provider_lat, 0.9))),
        );
        providers_out.insert(provider.clone(), Value::Object(detail));
    }
    let mean_latency = if latencies.is_empty() {
        0.0
    } else {
        exact_sum_floats(latencies.iter().copied()) / latencies.len() as f64
    };
    let max_latency = latencies.iter().copied().fold(0.0_f64, f64::max);
    let mut summary = Map::new();
    summary.insert("bin".into(), json!(absolute_path(Path::new(&opts.bin))));
    summary.insert("n".into(), json!(rows.len() as i64));
    summary.insert("concurrency".into(), json!(opts.concurrency));
    summary.insert("locality".into(), json!(opts.locality));
    summary.insert("rate".into(), json!(opts.rate));
    summary.insert("web_engines".into(), json!(opts.web_engines));
    summary.insert("keyless".into(), json!(true));
    let mut degraded = 0;
    let mut none_completed = 0;
    for row in rows {
        if let Some(stats) = row["provider_stats"].as_array() {
            if stats.iter().any(|stat| stat["status"] != "ok") {
                degraded += 1;
            }
            if !stats.iter().any(|stat| stat["status"] == "ok") {
                none_completed += 1;
            }
        }
    }
    summary.insert("rows_with_provider_issues".into(), json!(degraded));
    summary.insert(
        "rows_without_completed_provider".into(),
        json!(none_completed),
    );
    summary.insert(
        "errors".into(),
        json!(
            rows.iter()
                .filter(|row| truthy(row.get("error").unwrap_or(&Value::Null)))
                .count() as i64
        ),
    );
    summary.insert("wall_s".into(), json!(round_digits(wall, 2)));
    summary.insert(
        "p50_ms".into(),
        json!(round_int(speed_pct(&latencies, 0.5))),
    );
    summary.insert(
        "p90_ms".into(),
        json!(round_int(speed_pct(&latencies, 0.9))),
    );
    summary.insert("max_ms".into(), json!(round_int(max_latency)));
    summary.insert("mean_ms".into(), json!(round_int(mean_latency)));
    summary.insert(
        "places_with_good".into(),
        json!(
            rows.iter()
                .filter(|row| row
                    .get("good_urls")
                    .and_then(Value::as_array)
                    .map(|items| !items.is_empty())
                    .unwrap_or(false))
                .count() as i64
        ),
    );
    summary.insert(
        "good_urls_total".into(),
        json!(
            rows.iter()
                .map(|row| row
                    .get("good_urls")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0) as i64)
                .sum::<i64>()
        ),
    );
    summary.insert("good_only_from".into(), counter_value(&good_only_from));
    summary.insert(
        "places_good_only_from".into(),
        counter_value(&places_good_only_from),
    );
    summary.insert("providers".into(), Value::Object(providers_out));
    Value::Object(summary)
}

fn url_sets(out: &Value) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let good = out
        .get("good_urls")
        .and_then(Value::as_object)
        .ok_or_else(|| "output has no good_urls".to_string())?;
    let mut sets = BTreeMap::new();
    for (key, value) in good {
        let urls = value
            .as_array()
            .ok_or("invalid URL set")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .ok_or("invalid URL in comparison")
            })
            .collect::<Result<_, _>>()?;
        sets.insert(key.clone(), urls);
    }
    Ok(sets)
}

fn check_baseline(summary: &Value, ids: &BTreeSet<String>, other: &Value) -> Result<(), String> {
    for field in [
        "sample_sha256",
        "keyless",
        "web_engines",
        "locality",
        "concurrency",
        "rate",
        "n",
    ] {
        if summary[field].is_null() || summary[field] != other["summary"][field] {
            return Err(format!("incompatible comparison for {field}"));
        }
    }
    if !other["summary"]["configuration_sha256"].is_string()
        || !other["summary"]["pirgano_executable_sha256"].is_string()
    {
        return Err("baseline has no configuration or executable fingerprint".into());
    }
    if !ids.iter().eq(url_sets(other)?.keys()) {
        return Err("comparison has different or missing place IDs".into());
    }
    Ok(())
}

fn compare_outputs(current: &Value, other: &Value, other_path: &Path) -> Result<Value, String> {
    let a = url_sets(current)?;
    check_baseline(&current["summary"], &a.keys().cloned().collect(), other)?;
    let b = url_sets(other)?;
    let common: Vec<String> = a
        .keys()
        .filter(|key| b.contains_key(*key))
        .cloned()
        .collect();
    let mut base_total = 0usize;
    let mut kept = 0usize;
    let mut new = 0usize;
    let mut this_total = 0usize;
    let mut lost = 0usize;
    let mut won = 0usize;
    for key in &common {
        let left = &a[key];
        let right = &b[key];
        base_total += right.len();
        kept += left.intersection(right).count();
        new += left.difference(right).count();
        this_total += left.len();
        if !right.is_empty() && left.is_empty() {
            lost += 1;
        }
        if !left.is_empty() && right.is_empty() {
            won += 1;
        }
    }
    let mut out = Map::new();
    out.insert(
        "other".into(),
        json!(other_path.to_string_lossy().into_owned()),
    );
    out.insert("places".into(), json!(common.len() as i64));
    out.insert("other_good_urls".into(), json!(base_total as i64));
    out.insert("this_good_urls".into(), json!(this_total as i64));
    out.insert("kept".into(), json!(kept as i64));
    out.insert(
        "kept_fraction".into(),
        if base_total == 0 {
            Value::Null
        } else {
            json!(round_digits(kept as f64 / base_total as f64, 3))
        },
    );
    let union = this_total + base_total - kept;
    out.insert(
        "jaccard".into(),
        if union == 0 {
            Value::Null
        } else {
            json!(round_digits(kept as f64 / union as f64, 3))
        },
    );
    let config_changed =
        current["summary"]["configuration_sha256"] != other["summary"]["configuration_sha256"];
    out.insert("configuration_changed".into(), json!(config_changed));
    for field in [
        "p50_ms",
        "p90_ms",
        "errors",
        "rows_with_provider_issues",
        "rows_without_completed_provider",
    ] {
        if let (Some(a), Some(b)) = (
            current["summary"][field].as_f64(),
            other["summary"][field].as_f64(),
        ) {
            out.insert(format!("delta_{field}"), json!(a - b));
        }
    }
    out.insert("new".into(), json!(new as i64));
    out.insert("places_with_good_other_only".into(), json!(lost as i64));
    out.insert("places_with_good_this_only".into(), json!(won as i64));
    Ok(Value::Object(out))
}

fn print_speed_summary(out: &Value, opts: &PlacesSpeedOptions) {
    let summary = &out["summary"];
    let rate = if opts.rate == 0.0 {
        "max".to_string()
    } else {
        py_float_repr(opts.rate)
    };
    println!(
        "{} searches, c={}, rate={}, locality={}, errors={}",
        py_str(&summary["n"]),
        py_str(&summary["concurrency"]),
        rate,
        if opts.locality { "True" } else { "False" },
        py_str(&summary["errors"])
    );
    println!(
        "wall {} s | p50 {} | p90 {} | max {} ms",
        py_str(&summary["wall_s"]),
        py_str(&summary["p50_ms"]),
        py_str(&summary["p90_ms"]),
        py_str(&summary["max_ms"])
    );
    println!(
        "places with a good URL: {} | good URLs: {}",
        py_str(&summary["places_with_good"]),
        py_str(&summary["good_urls_total"])
    );
    println!(
        "good URLs found by one provider only: {}",
        py_str(&summary["good_only_from"])
    );
    println!(
        "places whose good URLs all come from one provider: {}",
        py_str(&summary["places_good_only_from"])
    );
    if let Some(providers) = summary["providers"].as_object() {
        for (provider, detail) in providers {
            let state = detail["status"]
                .as_object()
                .map(|map| {
                    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    entries
                        .iter()
                        .map(|(key, value)| format!("{key}={}", py_str(value)))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            println!(
                "  {:<14} {:<48} ok p50/p90 {}/{} ms",
                provider,
                state,
                py_str(&detail["ok_p50_ms"]),
                py_str(&detail["ok_p90_ms"])
            );
        }
    }
    if let Some(compare) = out.get("compare") {
        println!(
            "vs {}: kept {}/{} ({}), new {}, places good only there {}, only here {}",
            py_str(&compare["other"]),
            py_str(&compare["kept"]),
            py_str(&compare["other_good_urls"]),
            py_str(&compare["kept_fraction"]),
            py_str(&compare["new"]),
            py_str(&compare["places_with_good_other_only"]),
            py_str(&compare["places_with_good_this_only"])
        );
    }
}

fn speed_request(place: &Value, opts: &PlacesSpeedOptions, port: u16) -> Result<Value, String> {
    let query = search_query(place);
    let mut body = Map::new();
    body.insert("queries".into(), json!([query]));
    body.insert("category".into(), json!("places"));
    let mut near = Map::new();
    near.insert(
        "lat".into(),
        place.get("latitude").cloned().unwrap_or(Value::Null),
    );
    near.insert(
        "lon".into(),
        place.get("longitude").cloned().unwrap_or(Value::Null),
    );
    near.insert("radius_km".into(), json!(5));
    body.insert("near".into(), Value::Object(near));
    body.insert("max_results".into(), json!(10));
    if opts.locality
        && let Some(locality) = locality_of(place, &query)
    {
        body.insert("locality".into(), json!(locality));
    }
    let payload = dumps(&Value::Object(body.clone()), true, None);
    let started = Instant::now();
    let (response, error) = match http::request_json(
        port,
        "POST",
        "/v1/search",
        Some(payload.as_bytes()),
        Duration::from_secs(60),
    ) {
        Ok(value) if value["results"].is_array() && value["provider_stats"].is_array() => {
            (value, None)
        }
        Ok(_) => (json!({}), Some("invalid search response".to_owned())),
        Err(message) => (json!({}), Some(format!("HttpError({message})"))),
    };
    let latency_ms = round_digits(started.elapsed().as_secs_f64() * 1000.0, 1);
    let response_results = response
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut good_urls = Vec::new();
    let mut good_sources = Map::new();
    for hit in &response_results {
        let score = hit
            .get("entity_match")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if score >= GOOD {
            let url = hit
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            good_urls.push(Value::String(url.clone()));
            good_sources.insert(
                url,
                hit.get("sources").cloned().unwrap_or_else(|| json!([])),
            );
        }
    }
    let mut row = Map::new();
    row.insert(
        "qid".into(),
        place.get("qid").cloned().unwrap_or(Value::Null),
    );
    row.insert("query".into(), json!(query));
    row.insert(
        "locality".into(),
        body.get("locality").cloned().unwrap_or(Value::Null),
    );
    row.insert("latency_ms".into(), json!(latency_ms));
    row.insert(
        "server_latency_ms".into(),
        response.get("latency_ms").cloned().unwrap_or(Value::Null),
    );
    row.insert(
        "error".into(),
        error.map(Value::String).unwrap_or(Value::Null),
    );
    row.insert("good_urls".into(), Value::Array(good_urls));
    row.insert("good_sources".into(), Value::Object(good_sources));
    row.insert(
        "provider_stats".into(),
        response
            .get("provider_stats")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    Ok(Value::Object(row))
}

pub fn run_speed(opts: &PlacesSpeedOptions) -> Result<(), String> {
    if opts.concurrency <= 0 || !opts.rate.is_finite() || opts.rate < 0.0 || opts.n <= 0 {
        return Err(
            "expected positive sample size and concurrency, and a finite nonnegative rate".into(),
        );
    }
    let mut places = load_jsonl(&opts.sample, true)?;
    places.truncate(opts.n as usize);
    let mut seen = BTreeSet::new();
    if places.is_empty()
        || places.iter().any(|place| {
            let qid = &place["qid"];
            (!qid.is_string() && !qid.is_number())
                || py_key_string(qid).trim().is_empty()
                || !seen.insert(py_key_string(qid))
                || search_query(place).trim().is_empty()
                || !place["latitude"]
                    .as_f64()
                    .is_some_and(|x| (-90.0..=90.0).contains(&x))
                || !place["longitude"]
                    .as_f64()
                    .is_some_and(|x| (-180.0..=180.0).contains(&x))
        })
    {
        return Err(
            "expected a nonempty sample with unique qid, names and valid coordinates".into(),
        );
    }
    let offsets = (0..places.len())
        .map(|i| {
            if opts.rate == 0.0 {
                Ok(Duration::ZERO)
            } else {
                crate::mcp::interval(i as f64 / opts.rate)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut canonical = places.clone();
    canonical.iter_mut().for_each(Value::sort_all_objects);
    let sample_hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical).map_err(|e| e.to_string())?)
    );
    // Load and validate the other arm once, before starting the server or
    // spending requests. A changed file cannot replace the baseline mid-run.
    let baseline = if let Some(path) = opts.compare.as_ref() {
        let other: Value = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let expected = json!({"sample_sha256":sample_hash,"keyless":true,"web_engines":opts.web_engines,
            "locality":opts.locality,"rate":opts.rate,"concurrency":opts.concurrency,"n":places.len()});
        check_baseline(&expected, &seen, &other)?;
        Some((path, other))
    } else {
        None
    };
    if opts.out.exists() {
        return Err("choose a new output file for the speed test".into());
    }
    let binary = crate::agents::executable_hash(&opts.bin).map_err(|e| e.to_string())?;
    let config_bytes = opts
        .config
        .as_ref()
        .map(fs::read)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let config_hash = format!("{:x}", Sha256::digest(config_bytes));

    let cache = tempfile::Builder::new()
        .prefix("pirgano-bench-cache-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let port = free_port()?;
    let log_path = PathBuf::from(format!("{}.server.log", opts.out.to_string_lossy()));
    let log = File::create(&log_path).map_err(|error| error.to_string())?;
    let log_err = log.try_clone().map_err(|error| error.to_string())?;
    let mut command = Command::new(&opts.bin);
    command
        .args(["serve", "--bind", &format!("127.0.0.1:{port}")])
        .env_clear()
        .envs(isolated_env(cache.path(), opts.web_engines)?);
    if let Some(config) = &opts.config {
        command.env("PIRGANO_CONFIG", config);
    } else {
        let empty = cache.path().join("empty.toml");
        File::create(&empty).map_err(|error| error.to_string())?;
        command.env("PIRGANO_CONFIG", empty);
    }
    let child = command
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut guard = ServerGuard {
        child: Some(child),
        log_path: log_path.clone(),
    };

    let mut ready = false;
    for _ in 0..100 {
        if http::request(port, "GET", "/health", None, Duration::from_secs(1)).is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !ready {
        guard.stop();
        if opts.keep_cache {
            eprintln!("retained benchmark directory {}", cache.keep().display());
        }
        return Err(format!(
            "server did not start; see {}",
            guard.log_path.display()
        ));
    }

    let t_start = Instant::now();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Value>>> = Mutex::new((0..places.len()).map(|_| None).collect());
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let workers = (opts.concurrency as usize).min(places.len().max(1));
    thread::scope(|scope| -> Result<(), String> {
        for _ in 0..workers {
            thread::Builder::new()
                .spawn_scoped(scope, || {
                    loop {
                        let index = next.fetch_add(1, Ordering::SeqCst);
                        if index >= places.len() {
                            break;
                        }
                        let wait = offsets[index].saturating_sub(t_start.elapsed());
                        if !wait.is_zero() {
                            thread::sleep(wait);
                        }
                        let place = &places[index];
                        let result = speed_request(place, opts, port);
                        match result {
                            Ok(row) => {
                                results.lock().expect("results lock")[index] = Some(row);
                            }
                            Err(message) => {
                                errors.lock().expect("errors lock").push(message);
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })?;
    let wall = t_start.elapsed().as_secs_f64();
    guard.stop();
    if !opts.keep_cache {
        drop(cache);
    } else {
        eprintln!("retained benchmark directory {}", cache.keep().display());
    }
    if let Some(error) = errors.lock().expect("errors lock").first() {
        return Err(error.clone());
    }
    let rows: Vec<Value> = results
        .into_inner()
        .expect("results lock")
        .into_iter()
        .map(|row| row.unwrap_or(Value::Null))
        .collect();
    let mut summary = summarize_speed(&rows, opts, wall);
    summary["sample_sha256"] = json!(sample_hash);
    summary["pirgano_executable_sha256"] = json!(binary);
    summary["configuration_sha256"] = json!(config_hash);
    let mut good_urls = Map::new();
    for row in &rows {
        let qid = row.get("qid").map(py_key_string).unwrap_or_default();
        good_urls.insert(
            qid,
            row.get("good_urls").cloned().unwrap_or_else(|| json!([])),
        );
    }
    let mut out = Map::new();
    out.insert("summary".into(), summary);
    out.insert("good_urls".into(), Value::Object(good_urls));
    out.insert("rows".into(), Value::Array(rows));
    let mut value = Value::Object(out);
    if let Some((path, other)) = baseline {
        value["compare"] = compare_outputs(&value, &other, path)?;
    }
    File::create_new(&opts.out)
        .and_then(|mut file| file.write_all(dumps(&value, false, Some(1)).as_bytes()))
        .map_err(|error| error.to_string())?;
    print_speed_summary(&value, opts);
    Ok(())
}

fn py_key_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_str(other),
    }
}

#[derive(Clone, Debug)]
pub struct PlacesQualityOptions {
    pub sample: PathBuf,
    pub out: PathBuf,
    pub report: bool,
    pub audit: bool,
    pub compare: Option<PathBuf>,
    pub engines: String,
    pub bin: String,
    pub web_engines: bool,
    pub batch: bool,
    pub typed: bool,
    pub free_search: String,
    pub timeout: f64,
    pub interval: f64,
}

pub fn run_quality(opts: &PlacesQualityOptions) -> Result<(), String> {
    if opts.compare.is_some() && !opts.audit {
        return Err("Comparison requires --report --audit".into());
    }
    if opts.audit && !opts.report {
        return Err("The audit requires an offline report".into());
    }
    let places = load_jsonl(&opts.sample, false)?;
    if places.is_empty() {
        return Err("Empty sample".into());
    }
    if opts.report {
        let report = if opts.audit {
            paired::report(&places, &opts.out, opts.compare.as_deref())?
        } else {
            report_places(&places, &opts.out)?
        };
        println!("{}", dumps(&report, true, None));
        return Ok(());
    }
    let interval = crate::mcp::interval(opts.interval)?;
    if crate::mcp::interval(opts.timeout)?.is_zero() {
        return Err("expected positive timeout".into());
    }
    let tmp = tempfile::tempdir().map_err(|error| error.to_string())?;
    let capture = paired::Capture::start(opts, &places)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&opts.out)
        .map_err(|error| error.to_string())?;
    let config = EngineConfig {
        engines: &opts.engines,
        bin: &opts.bin,
        free_search: &opts.free_search,
        timeout: opts.timeout,
        web_engines: opts.web_engines,
    };
    let mut engines = make_engines(&config, tmp.path())?;
    let engine = engines
        .first_mut()
        .ok_or_else(|| "Select pirgano or free-search.".to_string())?;
    for (i, place) in places.iter().enumerate() {
        let started = Instant::now();
        let query = search_query(place);
        let (hits, raw) = if opts.engines == "free-search" {
            let (hits, raw) = engine
                .search(&query, 8)
                .map_err(|error| error.to_string())?;
            (
                serde_json::to_value(&hits).map_err(|error| error.to_string())?,
                raw,
            )
        } else {
            let mut params = Map::new();
            params.insert("query".into(), json!(query));
            params.insert("category".into(), json!("places"));
            params.insert("max_results".into(), json!(8));
            params.insert(
                "lat".into(),
                place.get("latitude").cloned().unwrap_or(Value::Null),
            );
            params.insert(
                "lon".into(),
                place.get("longitude").cloned().unwrap_or(Value::Null),
            );
            if opts.batch {
                params.insert("batch".into(), json!(true));
            }
            if opts.typed {
                params.insert(
                    "place_type".into(),
                    place.get("category").cloned().unwrap_or(Value::Null),
                );
            }
            let raw = engine
                .mcp
                .call("web_search", Value::Object(params))
                .map_err(|error| error.to_string())?;
            let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
            let hits = parsed
                .get("results")
                .cloned()
                .ok_or_else(|| "response has no results".to_string())?;
            (hits, raw)
        };
        let row = Value::Array(vec![json!(query), hits, json!(raw)]);
        writeln!(file, "{}", dumps(&row, false, None)).map_err(|error| error.to_string())?;
        file.flush().map_err(|error| error.to_string())?;
        let wait = interval.saturating_sub(started.elapsed());
        if i + 1 < places.len() && !wait.is_zero() {
            thread::sleep(wait);
        }
    }
    engine.mcp.close();
    if let Some(capture) = capture {
        capture.finish(opts)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_place() -> Value {
        json!({"name":"Castell de Palol d'Onyar","area":["Palol d'Onyar","Quart"]})
    }

    #[test]
    fn search_query_and_locality_match_python_sample() {
        let place = first_place();
        assert_eq!(
            search_query(&place),
            "Castell de Palol d'Onyar Palol d'Onyar Quart"
        );
        assert_eq!(
            locality_of(&place, &search_query(&place)).as_deref(),
            Some("Palol d'Onyar")
        );
        assert!(is_latin("Castell de Palol d'Onyar"));
        assert!(!is_latin("日本語"));
    }

    #[test]
    fn matches_and_page_and_metrics() {
        let place = json!({
            "name": "Castell de Palol d'Onyar",
            "english_name": null,
            "all_names": ["Castell de Palol d'Onyar"],
            "official_area": [],
            "area": ["Palol d'Onyar", "Quart"]
        });
        let good = json!({
            "title": "Castell de Palol d'Onyar",
            "url": "https://www.paloldonyar.cat/castell",
            "snippet": "visites"
        });
        let wiki = json!({
            "title": "Castell de Palol d'Onyar",
            "url": "https://commons.wikimedia.org/wiki/File:Castell.jpg",
            "snippet": ""
        });
        assert!(matches(&place, &good));
        assert!(page(&good));
        assert!(!page(&wiki));
        let metrics = metrics(&place, &[good, wiki]);
        assert!(metrics.name_at_3);
        assert!(metrics.page_at_3);
        assert!(metrics.page_first);
        assert!(!metrics.empty);
        assert!(page(&json!({"url": "https://notwikimedia.org/x"})));
    }

    #[test]
    fn quality_report_sums_metrics_and_checks_order() {
        let places = vec![
            json!({"name": "Alpha", "area": ["Spain"]}),
            json!({"name": "Beta", "area": ["France"]}),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.jsonl");
        let rows = [
            json!(["Alpha Spain", [{"title": "Alpha", "url": "https://example.com", "snippet": ""}], "raw"]),
            json!(["Beta France", [{"title": "Beta", "url": "https://commons.wikimedia.org/wiki/Beta", "snippet": ""}, {"title": "Beta", "url": "https://example.es", "snippet": ""}], "raw"]),
        ];
        fs::write(
            &path,
            rows.iter()
                .map(|row| dumps(row, false, None))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let report = report_places(&places, &path).unwrap();
        assert_eq!(report["n"], json!(2));
        assert_eq!(report["name_at_3"], json!(2));
        assert_eq!(report["page_at_3"], json!(2));
        assert_eq!(report["page_first"], json!(1));
        assert_eq!(report["empty"], json!(0));
        let mut bad = rows.to_vec();
        bad[1] = json!(["Wrong France", [], "raw"]);
        fs::write(
            &path,
            bad.iter()
                .map(|row| dumps(row, false, None))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        assert!(
            report_places(&places, &path)
                .unwrap_err()
                .contains("Different sample order at row 2")
        );
    }

    #[test]
    fn speed_percentile_uses_nearest_order_statistic() {
        let values = [4.0, 1.0, 3.0, 2.0];
        assert_eq!(speed_pct(&values, 0.5), 3.0);
        assert_eq!(speed_pct(&values, 0.9), 4.0);
        assert_eq!(speed_pct(&[1.0, 2.0], 0.5), 1.0);
        assert_eq!(speed_pct(&[], 0.5), 0.0);
        assert_eq!(speed_pct(&[7.0], 0.9), 7.0);
        assert_eq!(absolute_path(Path::new("/tmp/a/../b")), "/tmp/b");
    }

    #[test]
    fn japanese_sample_places_use_native_name_and_area() {
        let first = &json!({"name":"梶原八幡神社","area":["八王子市"]});
        assert_eq!(search_query(first), "梶原八幡神社 八王子市");
        assert_eq!(
            locality_of(first, &search_query(first)).as_deref(),
            Some("八王子市")
        );
        let latin_name = &json!({"name":"Sapporo City Hall Garden","area":["Sapporo","Japan"],"address":{"locality":"札幌市中央区"}});
        assert_eq!(
            search_query(latin_name),
            "Sapporo City Hall Garden Sapporo Japan"
        );
        assert_eq!(
            locality_of(latin_name, &search_query(latin_name)).as_deref(),
            Some("札幌市中央区")
        );
    }

    #[test]
    fn speed_summary_matches_python_order_statistic_and_provider_counts() {
        let row = |latency: f64, good: Value, sources: Value, stats: Value| {
            json!({
                "qid": "q", "query": "q", "locality": null,
                "latency_ms": latency, "server_latency_ms": null, "error": null,
                "good_urls": good, "good_sources": sources, "provider_stats": stats
            })
        };
        let rows = vec![
            row(
                4.0,
                json!(["a"]),
                json!({"a": ["bing:x"]}),
                json!([
                    {"provider": "bing", "status": "ok", "latency_ms": 10.0},
                    {"provider": "duck", "status": "error", "latency_ms": 0.0}
                ]),
            ),
            row(
                1.0,
                json!(["b", "c"]),
                json!({"b": ["bing:x", "ourrs:y"], "c": ["ourrs:z"]}),
                json!([{"provider": "bing", "status": "ok", "latency_ms": 20.0}]),
            ),
            row(
                3.0,
                json!([]),
                json!({}),
                json!([{"provider": "bing", "status": "error", "latency_ms": 0.0}]),
            ),
            row(
                2.0,
                json!(["d"]),
                json!({"d": ["ourrs:q"]}),
                json!([{"provider": "ourrs", "status": "ok", "latency_ms": 5.0}]),
            ),
        ];
        let opts = PlacesSpeedOptions {
            bin: "/tmp/pirgano".into(),
            sample: "sample.jsonl".into(),
            n: 150,
            concurrency: 2,
            rate: 0.0,
            config: None,
            web_engines: false,
            locality: false,
            out: "/tmp/out.json".into(),
            compare: None,
            keep_cache: false,
        };
        let summary = summarize_speed(&rows, &opts, 1.234);
        assert_eq!(summary["n"], json!(4));
        assert_eq!(summary["p50_ms"], json!(3));
        assert_eq!(summary["p90_ms"], json!(4));
        assert_eq!(summary["max_ms"], json!(4));
        assert_eq!(summary["mean_ms"], json!(2));
        assert_eq!(summary["places_with_good"], json!(3));
        assert_eq!(summary["good_urls_total"], json!(4));
        assert_eq!(summary["good_only_from"], json!({"bing": 1, "ourrs": 2}));
        assert_eq!(
            summary["places_good_only_from"],
            json!({"bing": 1, "ourrs": 1})
        );
        assert_eq!(
            summary["providers"]["bing"]["status"],
            json!({"ok": 2, "error": 1})
        );
        assert_eq!(
            summary["providers"]["bing"]["status"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            vec!["ok", "error"]
        );
        assert_eq!(summary["providers"]["bing"]["ok_p50_ms"], json!(10));
        assert_eq!(summary["providers"]["bing"]["ok_p90_ms"], json!(20));
        assert_eq!(summary["providers"]["duck"]["status"], json!({"error": 1}));
        assert_eq!(summary["providers"]["ourrs"]["status"], json!({"ok": 1}));
        assert_eq!(summary["wall_s"], json!(1.23));
    }

    #[test]
    fn speed_compare_counts_overlap_and_sets() {
        let summary = json!({"sample_sha256":"same","configuration_sha256":"same","pirgano_executable_sha256":"hash",
            "n":3,"rate":0.0,"locality":false,"concurrency":2,"web_engines":false,"keyless":true});
        let current = json!({
            "summary":summary,
            "good_urls": {
                "a": ["https://x", "https://y"],
                "b": ["https://new"],
                "c": []
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let other_path = dir.path().join("other.json");
        let other = json!({
            "summary":summary,
            "good_urls": {
                "a": ["https://x", "https://old"],
                "b": [],
                "c": []
            }
        });
        let compare = compare_outputs(&current, &other, &other_path).unwrap();
        assert_eq!(compare["places"], json!(3));
        assert_eq!(compare["jaccard"], json!(0.25));
        let mut incompatible = current.clone();
        incompatible["summary"]["sample_sha256"] = json!("different");
        assert!(
            compare_outputs(&incompatible, &other, &other_path)
                .unwrap_err()
                .contains("sample_sha256")
        );
        assert_eq!(compare["other_good_urls"], json!(2));
        assert_eq!(compare["this_good_urls"], json!(3));
        assert_eq!(compare["kept"], json!(1));
        assert_eq!(compare["new"], json!(2));
        assert_eq!(compare["places_with_good_other_only"], json!(0));
        assert_eq!(compare["places_with_good_this_only"], json!(1));
        assert_eq!(compare["kept_fraction"], json!(0.5));
        let mut bad = other.clone();
        bad["good_urls"]["a"] = json!(["x", false]);
        assert!(compare_outputs(&current, &bad, &other_path).is_err());
        bad["good_urls"].as_object_mut().unwrap().remove("a");
        assert!(compare_outputs(&current, &bad, &other_path).is_err());
        let mut bad = other;
        bad["summary"]
            .as_object_mut()
            .unwrap()
            .remove("configuration_sha256");
        assert!(compare_outputs(&current, &bad, &other_path).is_err());
    }

    #[test]
    fn speed_rejects_bad_baselines_before_launching_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let sample = dir.path().join("places.jsonl");
        fs::write(
            &sample,
            r#"{"name":"Harbor","qid":"A","latitude":0,"longitude":0}
{"name":"Pier","qid":"B","latitude":1,"longitude":1}"#,
        )
        .unwrap();
        let baseline = dir.path().join("old.json");
        fs::write(&baseline, "{}").unwrap();
        let mut opts = PlacesSpeedOptions {
            bin: "/nonexistent/pirgano".into(),
            sample,
            n: 2,
            concurrency: 1,
            rate: 1.0,
            config: None,
            web_engines: false,
            locality: false,
            out: dir.path().join("new.json"),
            compare: Some(baseline),
            keep_cache: false,
        };
        assert!(run_speed(&opts).unwrap_err().contains("sample_sha256"));
        opts.rate = f64::MIN_POSITIVE;
        assert!(run_speed(&opts).unwrap_err().contains("duration"));
        assert!(!opts.out.exists());
        assert!(!dir.path().join("new.json.server.log").exists());
    }
}
