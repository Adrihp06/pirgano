use crate::bench::{
    resolve_bin, resolve_fixtures, resolve_project_root, runtime_env, write_quality_recipe,
    write_runtime_config,
};
use crate::fixtures::{FIELDS, Fixtures, Scenario, load_fixtures, verify_reference};
use crate::metrics::run_cold;
use crate::scoring::{grams, overlap, total_grams};
use crate::server::FixtureServer;
use crate::util::{Result, value_bool, value_f64, value_str};
use serde_json::{Map, Value};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Duration;

pub const BOE_DAY_CASES: [(&str, &str, &str); 3] = [
    ("19", "33965", "pdf-33965"),
    ("21", "34244", "list-2026-10-21"),
    ("30", "35459", "pdf-35459"),
];

pub const BOE_TIMING_CASES: [(&str, &str, &str, [&str; 3]); 3] = [
    (
        "19",
        "33965",
        "pdf-33965",
        [
            "02012026AM01",
            "640.248,00",
            "15:00 horas del 30 de octubre de 2026",
        ],
    ),
    (
        "21",
        "34244",
        "list-2026-10-21",
        [
            "202635000004",
            "4.106.665,20",
            "23:59 horas del 13 de noviembre de 2026",
        ],
    ),
    (
        "30",
        "35459",
        "pdf-35459",
        [
            "LIC-26-008",
            "68.536,65",
            "23:59 horas del 30 de octubre de 2026",
        ],
    ),
];

#[derive(Clone, Debug)]
pub struct BoeQualityOptions {
    pub bin: Option<PathBuf>,
    pub fixtures: Option<PathBuf>,
    pub recipe: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub timeout: f64,
}

#[derive(Clone, Debug)]
pub struct BoeTimingOptions {
    pub bin: Option<PathBuf>,
    pub fixtures: Option<PathBuf>,
    pub recipe: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub rounds: i64,
    pub out: Option<PathBuf>,
    pub timeout: f64,
    pub delay_ms: u64,
}

#[derive(Clone, Debug)]
pub struct BoeCheckOptions {
    pub bin: Option<PathBuf>,
    pub fixtures: Option<PathBuf>,
    pub recipe: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub timeout: f64,
}

struct Prepared {
    project_root: PathBuf,
    bin: PathBuf,
    fixtures: Fixtures,
    _server: FixtureServer,
    _temp: tempfile::TempDir,
    config: PathBuf,
    env: std::collections::HashMap<String, String>,
    base: String,
}

fn prepare(
    project_root: Option<&std::path::Path>,
    bin: Option<&std::path::Path>,
    fixtures_dir: Option<&std::path::Path>,
    recipe: Option<&std::path::Path>,
) -> Result<Prepared> {
    let project_root = resolve_project_root(project_root);
    let fixtures_dir = resolve_fixtures(&project_root, fixtures_dir);
    let recipe_override = recipe.map(std::path::Path::to_path_buf);
    let fixtures = load_fixtures(
        &fixtures_dir,
        &project_root,
        recipe_override.as_deref(),
        true,
    )?;
    verify_reference(&fixtures)?;
    let bin = resolve_bin(&project_root, bin);
    if !bin.is_file() {
        return Err(format!("Pirgano binary not found: {}", bin.display()));
    }
    let bin = fs::canonicalize(&bin).unwrap_or(bin);
    let server = FixtureServer::new(&fixtures)?;
    server.start();
    let temp = tempfile::Builder::new()
        .prefix("bench-documents-boe-")
        .tempdir()
        .map_err(|error| format!("cannot create runtime directory: {error}"))?;
    let home = temp.path().join("home");
    fs::create_dir_all(home.join(".cache"))
        .and_then(|_| fs::create_dir_all(home.join(".config")))
        .map_err(|error| format!("cannot create runtime home: {error}"))?;
    let config = write_runtime_config(temp.path())?;
    let env = runtime_env(&home, temp.path());
    let base = server.base();
    Ok(Prepared {
        project_root,
        bin,
        fixtures,
        _server: server,
        _temp: temp,
        config,
        env,
        base,
    })
}

fn parse_u64_field(row: &Map<String, Value>, key: &str) -> Option<u64> {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn tail_chars(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        text.to_string()
    } else {
        chars[chars.len() - limit..].iter().collect()
    }
}

fn print_json_line(value: &Value) {
    println!(
        "{}",
        serde_json::to_string(value).unwrap_or_else(|_| "null".into())
    );
}

pub fn run_quality(opts: BoeQualityOptions) -> Result<i32> {
    if opts.timeout <= 0.0 {
        return Err("timeout must be positive".into());
    }
    let prepared = prepare(
        opts.project_root.as_deref(),
        opts.bin.as_deref(),
        opts.fixtures.as_deref(),
        opts.recipe.as_deref(),
    )?;
    let quality_recipe =
        write_quality_recipe(prepared._temp.path(), &prepared.fixtures.recipe_text)?;
    let timeout = Duration::from_secs_f64(opts.timeout);
    for (day, doc_id, scenario_name) in BOE_DAY_CASES {
        let scenario: &Scenario = prepared
            .fixtures
            .scenario(scenario_name)
            .ok_or_else(|| format!("missing scenario {scenario_name}"))?;
        let doc = prepared
            .fixtures
            .doc(doc_id)
            .ok_or_else(|| format!("missing document {doc_id}"))?;
        let url = scenario.url(&prepared.base);
        let cmd = vec![
            prepared.bin.display().to_string(),
            "-c".into(),
            prepared.config.display().to_string(),
            "scrape".into(),
            url,
            "--recipe".into(),
            quality_recipe.display().to_string(),
        ];
        let cold = run_cold(&cmd, &prepared.env, &prepared.project_root, timeout)?;
        if cold.timed_out {
            return Err(format!("timeout after {:.1}s for day {day}", cold.seconds));
        }
        if cold.returncode != 0 {
            return Err(format!(
                "scrape failed for day {day}: {}",
                cold.stderr.trim()
            ));
        }
        let output: Value = serde_json::from_str(cold.stdout.trim())
            .map_err(|error| format!("bad json for day {day}: {error}"))?;
        let rows = output
            .get("rows")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("missing rows for day {day}"))?;
        if rows.len() != 1 {
            return Err(format!("expected one row for day {day}"));
        }
        let row = rows[0]
            .as_object()
            .ok_or_else(|| format!("row is not an object for day {day}"))?;
        let text = row.get("_pdf_text").and_then(Value::as_str).unwrap_or("");
        let chars = parse_u64_field(row, "_pdf_chars")
            .ok_or_else(|| format!("missing or invalid _pdf_chars for day {day}"))?;
        if chars > text.chars().count() as u64 {
            return Err("Text truncated".into());
        }
        let reference = grams(&doc.body_text);
        let reference_total = total_grams(&reference);
        let candidate = grams(text);
        let pirgano = overlap(&reference, &candidate);
        let coverage_value = if reference_total > 0 {
            Some(pirgano as f64 / reference_total as f64)
        } else {
            None
        };
        let mut out = Map::new();
        out.insert("day".into(), Value::String(day.to_string()));
        out.insert("reference".into(), Value::from(reference_total as u64));
        out.insert("pirgano".into(), Value::from(pirgano as u64));
        out.insert("pypdf".into(), Value::Null);
        out.insert(
            "coverage".into(),
            coverage_value.map(Value::from).unwrap_or(Value::Null),
        );
        print_json_line(&Value::Object(out));
    }
    Ok(0)
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0)
    }
}

pub fn run_timing(opts: BoeTimingOptions) -> Result<i32> {
    if !(1..=5).contains(&opts.rounds) {
        return Err("rounds must be between 1 and 5".into());
    }
    if opts.timeout <= 0.0 {
        return Err("timeout must be positive".into());
    }
    let prepared = prepare(
        opts.project_root.as_deref(),
        opts.bin.as_deref(),
        opts.fixtures.as_deref(),
        opts.recipe.as_deref(),
    )?;
    let mut out_stream = match opts.out.as_deref() {
        Some(path) => {
            let file = File::options()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
            Some(BufWriter::new(file))
        }
        None => None,
    };
    let timeout = Duration::from_secs_f64(opts.timeout);
    let mut timings: Vec<f64> = Vec::new();
    let rounds = opts.rounds as usize;
    for _round in 0..rounds {
        for (day, doc_id, scenario_name, expected) in BOE_TIMING_CASES {
            let scenario = prepared
                .fixtures
                .scenario(scenario_name)
                .ok_or_else(|| format!("missing scenario {scenario_name}"))?;
            let fixture_doc = prepared
                .fixtures
                .doc(doc_id)
                .ok_or_else(|| format!("missing document {doc_id}"))?;
            for (field, expected_value) in FIELDS.iter().zip(expected.iter()) {
                let fixture_value = fixture_doc.fields.get(*field).map(String::as_str);
                if fixture_value != Some(*expected_value) {
                    return Err(format!(
                        "reference table differs from fixture for {doc_id} {field}"
                    ));
                }
            }
            let url = scenario.url(&prepared.base);
            let cmd = vec![
                prepared.bin.display().to_string(),
                "-c".into(),
                prepared.config.display().to_string(),
                "scrape".into(),
                url.clone(),
                "--recipe".into(),
                prepared.fixtures.recipe_path.display().to_string(),
            ];
            let (seconds, returncode, stdout, stderr, timed_out) =
                match run_cold(&cmd, &prepared.env, &prepared.project_root, timeout) {
                    Ok(cold) => (
                        cold.seconds,
                        cold.returncode,
                        cold.stdout,
                        cold.stderr,
                        cold.timed_out,
                    ),
                    Err(error) => (0.0, -1, String::new(), error, false),
                };
            let mut stderr_tail = tail_chars(&stderr, 500);
            let rows: Vec<Value> = if timed_out {
                stderr_tail = format!("timeout after {seconds:.1}s");
                Vec::new()
            } else if stdout.trim().is_empty() {
                Vec::new()
            } else {
                match serde_json::from_str::<Value>(stdout.trim()) {
                    Ok(output) => output
                        .get("rows")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    Err(error) => {
                        if !stderr_tail.is_empty() {
                            stderr_tail.push(' ');
                        }
                        stderr_tail.push_str(&format!("bad json: {error}"));
                        Vec::new()
                    }
                }
            };
            let link = if scenario.kind == "pdf" {
                url.clone()
            } else {
                format!("{url}pdfs/BOE-B-2026-{doc_id}.pdf")
            };
            let matched: Vec<&Value> = rows
                .iter()
                .filter(|row| value_str(row, "pdf") == Some(link.as_str()))
                .collect();
            let empty = Value::Object(Map::new());
            let row = matched.first().copied().unwrap_or(&empty);
            let actual = [
                value_str(row, "expediente").unwrap_or(""),
                value_str(row, "valor_estimado_eur").unwrap_or(""),
                value_str(row, "plazo").unwrap_or(""),
            ];
            let correct = actual
                .iter()
                .zip(expected.iter())
                .filter(|(left, right)| left == right)
                .count();
            let ok = rows.len() == matched.len()
                && matched.len() == 1
                && correct == 3
                && returncode == 0
                && !timed_out;
            if ok {
                timings.push(seconds);
            }
            let mut result = Map::new();
            result.insert("engine".into(), Value::String("pirgano".into()));
            result.insert("day".into(), Value::String(day.to_string()));
            result.insert("seconds".into(), Value::from(seconds));
            result.insert("correct".into(), Value::from(correct as u64));
            result.insert("ok".into(), Value::Bool(ok));
            result.insert("rows".into(), Value::Array(rows));
            result.insert("error".into(), Value::String(stderr_tail));
            let result = Value::Object(result);
            if let Some(stream) = out_stream.as_mut() {
                writeln!(
                    stream,
                    "{}",
                    serde_json::to_string(&result).unwrap_or_else(|_| "null".into())
                )
                .map_err(|error| format!("cannot write timing result: {error}"))?;
                stream
                    .flush()
                    .map_err(|error| format!("cannot flush timing result: {error}"))?;
            } else {
                print_json_line(&result);
            }
            println!("pirgano {day} {seconds:.3} {correct} {ok}");
            if opts.delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(opts.delay_ms));
            }
        }
    }
    let expected_runs = BOE_TIMING_CASES.len() * rounds;
    let median_value = median(&timings);
    println!(
        "pirgano {} {}",
        timings.len(),
        median_value
            .map(|value| format!("{value}"))
            .unwrap_or_else(|| "None".into())
    );
    if timings.len() != expected_runs {
        eprintln!("Incomplete comparison. Check raw results.");
        return Ok(1);
    }
    if let Some(stream) = out_stream.as_mut() {
        stream
            .flush()
            .map_err(|error| format!("cannot flush timing results: {error}"))?;
    }
    Ok(0)
}

pub fn run_check(opts: BoeCheckOptions) -> Result<i32> {
    if opts.timeout <= 0.0 {
        return Err("timeout must be positive".into());
    }
    let prepared = prepare(
        opts.project_root.as_deref(),
        opts.bin.as_deref(),
        opts.fixtures.as_deref(),
        opts.recipe.as_deref(),
    )?;
    let original_recipe = prepared.fixtures.recipe_text.clone();
    let parsed: toml::Value =
        toml::from_str(&original_recipe).map_err(|error| format!("invalid recipe: {error}"))?;
    let fast_default = parsed
        .get("fast_pdf")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    if !fast_default {
        return Err("recipe fast_pdf must be true".into());
    }
    let mut recipe_paths = Vec::new();
    let mut fast_modes = Vec::new();
    for fast in [true, false] {
        let path = prepared
            ._temp
            .path()
            .join(format!("recipe-fast-{fast}.toml"));
        let mut lines: Vec<String> = original_recipe
            .lines()
            .map(|line| {
                if line.trim_start().starts_with("fast_pdf") {
                    format!("fast_pdf = {fast}")
                } else {
                    line.to_string()
                }
            })
            .collect();
        lines.insert(0, "provenance = true".into());
        let mut text = lines.join("\n");
        text.push('\n');
        fs::write(&path, text).map_err(|error| format!("cannot write recipe variant: {error}"))?;
        recipe_paths.push(path);
        fast_modes.push(fast);
    }
    let timeout = Duration::from_secs_f64(opts.timeout);
    for (fast, recipe_path) in fast_modes.iter().zip(recipe_paths.iter()) {
        for scenario in &prepared.fixtures.scenarios {
            let url = scenario.url(&prepared.base);
            let cmd = vec![
                prepared.bin.display().to_string(),
                "-c".into(),
                prepared.config.display().to_string(),
                "scrape".into(),
                url,
                "--recipe".into(),
                recipe_path.display().to_string(),
            ];
            let cold = run_cold(&cmd, &prepared.env, &prepared.project_root, timeout)?;
            if cold.timed_out {
                return Err(format!(
                    "timeout after {:.1}s for fast={fast} {}",
                    cold.seconds, scenario.name
                ));
            }
            if cold.returncode != 0 {
                return Err(format!(
                    "scrape failed for fast={fast} {}: {}",
                    scenario.name,
                    cold.stderr.trim()
                ));
            }
            let output: Value = serde_json::from_str(cold.stdout.trim())
                .map_err(|error| format!("bad json for fast={fast} {}: {error}", scenario.name))?;
            if output.get("truncated").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "output truncated for fast={fast} {}",
                    scenario.name
                ));
            }
            let rows = output
                .get("rows")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("missing rows for fast={fast} {}", scenario.name))?;
            if rows.len() != scenario.documents.len() {
                return Err(format!(
                    "row count mismatch for fast={fast} {}: {} != {}",
                    scenario.name,
                    rows.len(),
                    scenario.documents.len()
                ));
            }
            for (row, doc_id) in rows.iter().zip(scenario.documents.iter()) {
                let Some(row) = row.as_object() else {
                    return Err(format!(
                        "row is not an object for fast={fast} {}",
                        scenario.name
                    ));
                };
                let doc = prepared
                    .fixtures
                    .doc(doc_id)
                    .ok_or_else(|| format!("missing document {doc_id}"))?;
                let pdf = row.get("pdf").and_then(Value::as_str).unwrap_or("");
                if !pdf.ends_with(&doc.pdf) {
                    return Err(format!("pdf URL mismatch for fast={fast} {doc_id}: {pdf}"));
                }
                let provenance_text = row
                    .get("_provenance")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("missing provenance for fast={fast} {doc_id}"))?;
                let provenance: Value = serde_json::from_str(provenance_text)
                    .map_err(|error| format!("bad provenance for {doc_id}: {error}"))?;
                for (field, value) in &doc.fields {
                    if row.get(field).and_then(Value::as_str) != Some(value.as_str()) {
                        return Err(format!("field mismatch for fast={fast} {doc_id} {field}"));
                    }
                    let source = provenance
                        .get(field)
                        .ok_or_else(|| format!("missing provenance field {doc_id} {field}"))?;
                    if value_str(source, "url") != Some(pdf) {
                        return Err(format!("provenance URL mismatch for {doc_id} {field}"));
                    }
                    if *fast {
                        let page = source.get("page").and_then(Value::as_u64).unwrap_or(0);
                        if page == 0 {
                            return Err(format!("missing provenance page for {doc_id} {field}"));
                        }
                    }
                }
            }
            println!("check fast={fast} {:<20} ok", scenario.name);
        }
    }
    Ok(0)
}

pub fn quality_for_test(doc_body: &str, pdf_text: &str) -> (usize, usize) {
    let reference = grams(doc_body);
    let candidate = grams(pdf_text);
    (overlap(&reference, &candidate), total_grams(&reference))
}

pub fn expected_fields() -> [(&'static str, &'static str, &'static str, [&'static str; 3]); 3] {
    BOE_TIMING_CASES
}

pub fn timing_ok(result: &Value) -> bool {
    value_bool(result, "ok").unwrap_or(false) && value_f64(result, "seconds").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{default_fixtures_dir, default_project_root};

    #[test]
    fn boe_reference_table_matches_frozen_fixtures() {
        let root = default_project_root();
        let fixtures = load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap();
        for (day, doc_id, scenario_name, expected) in BOE_TIMING_CASES {
            assert!(!day.is_empty());
            let doc = fixtures.doc(doc_id).unwrap();
            let scenario = fixtures.scenario(scenario_name).unwrap();
            assert_eq!(scenario.documents, vec![doc_id]);
            for (field, value) in FIELDS.iter().zip(expected.iter()) {
                assert_eq!(doc.fields.get(*field).map(String::as_str), Some(*value));
            }
        }
    }

    #[test]
    fn quality_counts_match_self() {
        let body = "uno dos tres cuatro cinco seis siete";
        let (numerator, denominator) = quality_for_test(body, body);
        assert_eq!(numerator, 3);
        assert_eq!(denominator, 3);
    }

    #[test]
    fn regex_imports_are_used() {
        assert!(regex::Regex::new(r"\w+").is_ok());
        assert!(value_bool(&serde_json::json!({"ok": true}), "ok").unwrap());
        assert_eq!(
            value_f64(&serde_json::json!({"seconds": 1.0}), "seconds"),
            Some(1.0)
        );
    }
}
