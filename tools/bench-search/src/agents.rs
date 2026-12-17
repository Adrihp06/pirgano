//! Agent benchmark orchestration and offline reporting.

mod inline;

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::dataset::{self, Query};
use crate::engines::{EngineConfig, QueryEngine, make_engines};
use crate::mcp::ToolError;
use crate::model::{EvidenceAt, Row};
use crate::pyjson::{dumps, py_float_repr, round_digits};
use crate::pyrandom::PyRandom;
use crate::scoring::{markdown, summarize};
use crate::text::coverage;

const DUCKDUCKGO_PRESET: &str = include_str!("../../../examples/duckduckgo-wait.toml");

#[derive(serde::Deserialize)]
struct SearchDiagnostics {
    #[serde(default)]
    warnings: Vec<String>,
}

pub const TOP_K: i64 = 8;
pub const FETCHES: i64 = 3;
pub const FETCH_TOKENS: i64 = 3000;

#[derive(Clone, Debug)]
pub struct AgentsOptions {
    pub engines: String,
    pub bin: String,
    pub free_search: String,
    pub out: Option<PathBuf>,
    pub resume: bool,
    pub report: Option<PathBuf>,
    pub smoke: bool,
    pub limit: Option<i64>,
    pub multilingual: bool,
    pub lang: Option<String>,
    pub interleave_langs: bool,
    pub seed: i64,
    pub top_k: i64,
    pub fetches: i64,
    pub fixed_fetches: bool,
    pub inline_pages: Option<usize>,
    pub fetch_tokens: i64,
    pub timeout: f64,
    pub pause: f64,
    pub web_engines: bool,
    pub duckduckgo: bool,
    pub record_providers: bool,
}

pub struct SelectOptions {
    pub smoke: bool,
    pub multilingual: bool,
    pub lang: Option<String>,
    pub limit: Option<i64>,
    pub seed: i64,
}

pub fn select(qs: &[Query], opts: &SelectOptions) -> Vec<Query> {
    if opts.smoke && opts.multilingual {
        return qs.iter().take(6).cloned().collect();
    }
    if opts.smoke {
        return qs
            .iter()
            .filter(|q| q.id == "006-en" || q.id == "029-es")
            .cloned()
            .collect();
    }
    let mut selected: Vec<Query> = if let Some(lang) = &opts.lang {
        qs.iter().filter(|q| q.lang == *lang).cloned().collect()
    } else {
        qs.to_vec()
    };
    if let Some(limit) = opts.limit
        && limit != 0
    {
        let mut ids: Vec<i64> = selected
            .iter()
            .map(|q| q.intent)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut rng = PyRandom::new(opts.seed);
        rng.shuffle(&mut ids);
        let divisor = if opts.lang.is_some() {
            1
        } else if opts.multilingual {
            6
        } else {
            2
        };
        let keep_count = std::cmp::max(1, limit.div_euclid(divisor)) as usize;
        let keep: HashSet<i64> = ids.into_iter().take(keep_count).collect();
        selected.retain(|q| keep.contains(&q.intent));
    }
    selected
}

pub fn interleave_languages(qs: Vec<Query>, seed: i64) -> Vec<Query> {
    let mut languages: Vec<String> = Vec::new();
    for query in &qs {
        if !languages.contains(&query.lang) {
            languages.push(query.lang.clone());
        }
    }
    if languages.len() < 2 {
        return qs;
    }
    let mut order = languages;
    PyRandom::new(seed).shuffle(&mut order);
    let mut intents: Vec<i64> = Vec::new();
    let mut grouped: HashMap<i64, Vec<Query>> = HashMap::new();
    for query in qs {
        if !grouped.contains_key(&query.intent) {
            intents.push(query.intent);
        }
        grouped.entry(query.intent).or_default().push(query);
    }
    let mut out = Vec::new();
    for (intent_index, intent) in intents.into_iter().enumerate() {
        let members = grouped.remove(&intent).unwrap_or_default();
        let count = order.len();
        let offset = intent_index % count;
        let rotated: Vec<&String> = order.iter().cycle().skip(offset).take(count).collect();
        let mut keyed: Vec<(usize, Query)> = members
            .into_iter()
            .map(|query| {
                let position = rotated
                    .iter()
                    .position(|lang| **lang == query.lang)
                    .unwrap_or(count);
                (position, query)
            })
            .collect();
        keyed.sort_by_key(|(position, _)| *position);
        out.extend(keyed.into_iter().map(|(_, query)| query));
    }
    out
}

fn fresh_row(engine: &str, q: &Query) -> Row {
    Row {
        qid: q.id.clone(),
        engine: engine.to_string(),
        date: Local::now().date_naive().format("%Y-%m-%d").to_string(),
        calls: 0,
        tokens: 0,
        time_s: 0.0,
        results: Vec::new(),
        fetched: Vec::new(),
        errors: Vec::new(),
        warnings: None,
        evidence_at: None,
        inline: None,
    }
}

fn found(row: &mut Row, via: &str, url: &str, index: usize) {
    row.evidence_at = Some(EvidenceAt {
        via: via.to_string(),
        url: url.to_string(),
        source_index: Some(index),
        s: row.time_s,
        calls: row.calls,
        tokens: row.tokens,
    });
}

pub fn run_query<E: QueryEngine + ?Sized>(
    engine: &mut E,
    q: &Query,
    top_k: usize,
    fetches: usize,
    fetch_tokens: usize,
    fixed_fetches: bool,
    clock: &mut dyn FnMut() -> f64,
) -> Row {
    let mut row = fresh_row(engine.name(), q);

    fn call<T, F>(
        row: &mut Row,
        name: &str,
        clock: &mut dyn FnMut() -> f64,
        function: F,
    ) -> Option<T>
    where
        F: FnOnce() -> Result<(T, String), ToolError>,
    {
        row.calls += 1;
        let start = clock();
        let value = match function() {
            Ok((value, raw)) => {
                row.tokens += (raw.chars().count() / 4) as u64;
                if name == "search" && row.engine == "pirgano" {
                    // Preserve coverage diagnostics without giving the grader
                    // a chance to count a warning as answer evidence.
                    row.warnings = serde_json::from_str::<SearchDiagnostics>(&raw)
                        .ok()
                        .map(|d| d.warnings);
                }
                Some(value)
            }
            Err(error) => {
                let message: String = error.to_string().chars().take(200).collect();
                row.errors.push(format!("{name}: {message}"));
                None
            }
        };
        row.time_s = round_digits(row.time_s + clock() - start, 3);
        value
    }

    row.results =
        call(&mut row, "search", clock, || engine.search(&q.query, top_k)).unwrap_or_default();
    let snippets: Vec<(String, String)> = row
        .results
        .iter()
        .map(|hit| (hit.url.clone(), format!("{}\n{}", hit.title, hit.snippet)))
        .collect();
    for (index, (url, text)) in snippets.into_iter().enumerate() {
        if coverage(&q.evidence, &text) == 1.0 {
            found(&mut row, "snippet", &url, index + 1);
            if fixed_fetches {
                break;
            }
            return row;
        }
    }
    if !engine.search_only() {
        let mut visited = HashSet::new();
        let candidates: Vec<String> = row
            .results
            .iter()
            .filter(|hit| visited.insert(&hit.url))
            .take(fetches)
            .map(|hit| hit.url.clone())
            .collect();
        for url in candidates {
            let page = call(&mut row, "fetch", clock, || {
                engine.fetch(&url, &q.query, fetch_tokens)
            });
            let Some(mut page) = page else {
                continue;
            };
            // A recorded match must be reproducible from the retained text.
            page.limit_recording(fetch_tokens.saturating_mul(6));
            let matched = row.evidence_at.is_none() && coverage(&q.evidence, &page.text) == 1.0;
            if matched {
                let index = row.fetched.len() + 1;
                found(&mut row, "fetch", &page.url, index);
            }
            row.fetched.push(page);
            if matched && !fixed_fetches {
                break;
            }
        }
    }
    row
}

// Only the unterminated tail can be an interrupted append. Interior corruption
// and malformed complete lines are fatal. Validate metadata before repairing.
fn resume_prefix(bytes: &[u8]) -> usize {
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let tail = &bytes[end..];
    if !tail.is_empty() && serde_json::from_slice::<Value>(tail).is_err_and(|e| e.is_eof()) {
        end
    } else {
        bytes.len()
    }
}

fn selected_hash(ids: &[&str]) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(ids).expect("string IDs"))
    )
}

fn parse_rows(text: &str, path: &Path) -> anyhow::Result<Vec<Value>> {
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            serde_json::from_str(line).map_err(|error| {
                anyhow::anyhow!("invalid row {} in {}: {error}", i + 1, path.display())
            })
        })
        .collect()
}

fn validate_run(meta: &Value, rows: &[Value], qs: &HashMap<String, Query>) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    let n = meta["queries"].as_u64().context("missing query count")?;
    let engines = meta["engines"].as_array().context("missing engines")?;
    ensure!(n > 0 && !engines.is_empty(), "empty benchmark");
    let mut ids = HashSet::new();
    let mut order = Vec::new();
    let mut pairs = HashSet::new();
    for row in rows {
        let qid = row["qid"].as_str().context("missing query ID")?;
        let engine = row["engine"].as_str().context("missing engine")?;
        ensure!(
            qs.contains_key(qid) && engines.contains(&row["engine"]),
            "unknown pair {engine}/{qid}"
        );
        inline::validate(meta, row, &qs[qid])?;
        ensure!(pairs.insert((engine, qid)), "duplicate pair {engine}/{qid}");
        if ids.insert(qid) {
            order.push(qid);
        }
    }
    if let Some(expected) = meta.get("selection_sha256") {
        ensure!(
            expected == &selected_hash(&order),
            "query selection or order changed"
        );
    }
    ensure!(
        ids.len() as u64 == n && pairs.len() == ids.len() * engines.len(),
        "incomplete benchmark, expected {n} queries for each engine"
    );
    Ok(())
}

/// A checked capture of the internal agent suite, including private result text.
pub struct Capture {
    pub meta: Value,
    pub queries: HashMap<String, Query>,
    pub rows: Vec<Value>,
    pub rows_sha256: String,
    pub meta_sha256: String,
}

/// Validate the query suite, selection and order before any offline analysis.
pub fn read_capture(run: &Path) -> anyhow::Result<Capture> {
    let meta_text = fs::read_to_string(run.join("meta.json"))?;
    let meta: Value = serde_json::from_str(&meta_text)?;
    let multilingual = meta
        .get("multilingual")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let suite = dataset::suite(multilingual);
    if meta.get("set_hash").and_then(Value::as_str) != Some(suite.set_hash.as_str()) {
        anyhow::bail!("the query set changed since this run");
    }
    let queries: HashMap<String, Query> = suite
        .queries
        .into_iter()
        .map(|q| (q.id.clone(), q))
        .collect();
    let path = run.join("rows.jsonl");
    let text = fs::read_to_string(&path)?;
    let rows = parse_rows(&text, &path)?;
    validate_run(&meta, &rows, &queries)?;
    Ok(Capture {
        meta,
        rows,
        queries,
        rows_sha256: format!("{:x}", Sha256::digest(text)),
        meta_sha256: format!("{:x}", Sha256::digest(meta_text)),
    })
}

/// The same bytes feed the caller and the digest. A copy to a different
/// machine can change file names, modification times or directory order.
pub fn provider_records(
    dir: &Path,
    mut consume: impl FnMut(&[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<Value> {
    anyhow::ensure!(
        dir.symlink_metadata()?.is_dir(),
        "expected provider directory"
    );
    let mut hashes = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        anyhow::ensure!(
            entry.file_type()?.is_file(),
            "expected regular provider record"
        );
        let bytes = fs::read(entry.path())?;
        consume(&bytes)?;
        hashes.push(Sha256::digest(bytes));
    }
    hashes.sort_unstable();
    let mut digest = Sha256::new();
    for hash in &hashes {
        digest.update(hash);
    }
    Ok(json!({"count":hashes.len(),"sha256":format!("{:x}",digest.finalize())}))
}

fn no_search_reply(row: &Row) -> bool {
    row.engine == "pirgano"
        && row.calls == 1
        && row.tokens == 0
        && row.results.is_empty()
        && row.fetched.is_empty()
        && row.evidence_at.is_none()
        && row.inline.is_none()
        && matches!(row.errors.as_slice(), [error] if error.starts_with("search:"))
}

// A provider file is committed by the MCP server *before* the agent appends
// its row. An explicit search error can precede fusion and leave no file.
// Such rows remain misses. Only a complete manifest can be replayed.
fn recorded_prefix<'a>(
    run: &Path,
    queries: impl Iterator<Item = &'a Query>,
    search_errors: &HashSet<String>,
) -> anyhow::Result<Value> {
    let mut expected = HashMap::new();
    for q in queries {
        anyhow::ensure!(
            expected.insert(q.query.as_str(), q.id.as_str()).is_none(),
            "ambiguous provider query"
        );
    }
    let mut result = provider_records(&run.join("providers"), |bytes| {
        #[derive(serde::Deserialize)]
        struct Header {
            queries: Vec<String>,
        }
        let header: Header = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("invalid provider recording"))?;
        anyhow::ensure!(
            header.queries.len() == 1 && expected.remove(header.queries[0].as_str()).is_some(),
            "orphan or duplicate provider recording, refusing to repeat a search"
        );
        Ok(())
    })?;
    anyhow::ensure!(
        expected.values().all(|id| search_errors.contains(*id)),
        "missing provider recording for a completed search"
    );
    if !expected.is_empty() {
        result["missing_after_search_error"] = json!(expected.len());
        eprintln!(
            "{} search failures without provider records. Provider replay is unavailable.",
            expected.len()
        );
    }
    Ok(result)
}

fn save_recording_metadata(run: &Path, metadata: &Value) -> Result<(), String> {
    let mut pending = tempfile::NamedTempFile::new_in(run).map_err(|e| e.to_string())?;
    pending
        .write_all(dumps(metadata, true, Some(1)).as_bytes())
        .map_err(|e| e.to_string())?;
    pending
        .persist(run.join("meta.json"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn write_report(run: &Path) -> anyhow::Result<()> {
    let Capture {
        meta,
        rows,
        queries,
        rows_sha256,
        meta_sha256,
    } = read_capture(run)?;
    let baseline = meta
        .get("baseline")
        .and_then(Value::as_str)
        .unwrap_or("pirgano");
    let mut summary = summarize(&rows, &queries, baseline);
    anyhow::ensure!(
        summary["evidence_audit"]["cases"]
            .as_array()
            .is_some_and(|cases| cases.len() == rows.len()),
        "every row requires an evidence rule"
    );
    summary["evidence_audit"]["rows_sha256"] = json!(rows_sha256);
    summary["evidence_audit"]["meta_sha256"] = json!(meta_sha256);
    if meta.get("inline_pages").is_some() {
        summary["inline_pages"] =
            inline::report(&meta, &rows, &queries, &summary["evidence_audit"])?;
    }
    fs::write(run.join("summary.json"), dumps(&summary, true, Some(1)))?;
    let text = markdown(&summary, &meta);
    fs::write(run.join("summary.md"), &text)?;
    let prefix = text.split("## cat:").next().unwrap_or(&text);
    println!("{prefix}");
    println!("full report: {}", run.join("summary.md").display());
    Ok(())
}

// Fingerprint the actual executable passed to --bin, including a wrapper
// when one is used. Do not copy the path or environment into reports.
pub(crate) fn executable_hash(bin: &str) -> anyhow::Result<String> {
    let path = Path::new(bin);
    let path = if path.components().count() > 1 {
        path.to_owned()
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(bin))
            .find(|path| path.is_file())
            .ok_or_else(|| anyhow::anyhow!("--bin is not on PATH"))?
    };
    file_hash(&path)
}

fn file_hash(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub fn command_version(command: &[String]) -> anyhow::Result<String> {
    if command.is_empty() {
        anyhow::bail!("empty version command");
    }
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            let output = child.wait_with_output()?;
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
        if start.elapsed() > Duration::from_secs(180) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("version check timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn number_eq(a: &Value, b: &Value) -> Option<bool> {
    let af = match a {
        Value::Number(n) => n.as_f64(),
        Value::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
        _ => None,
    };
    let bf = match b {
        Value::Number(n) => n.as_f64(),
        Value::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
        _ => None,
    };
    match (af, bf) {
        (Some(x), Some(y)) => Some(x == y),
        _ => None,
    }
}

fn python_eq(a: &Value, b: &Value) -> bool {
    if let Some(equal) = number_eq(a, b) {
        return equal;
    }
    if let Some(equal) = number_eq(b, a) {
        return equal;
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| python_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(key, value)| {
                    y.get(key)
                        .map(|other| python_eq(value, other))
                        .unwrap_or(false)
                })
        }
        _ => false,
    }
}

// A persistent empty file allows independent processes to agree on the
// same inode. The OS releases the lock even after an interrupted run.
fn lock_run(run: &Path) -> Result<fs::File, String> {
    let guard = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(run.join(".collector.lock"))
        .map_err(|e| e.to_string())?;
    guard
        .try_lock()
        .map_err(|e| format!("benchmark directory is busy or cannot be locked: {e}"))?;
    Ok(guard)
}

pub fn run(opts: &AgentsOptions) -> Result<(), String> {
    if opts.duckduckgo && opts.web_engines {
        return Err("select either DuckDuckGo or the full HTML engine pool".into());
    }
    if let Some(report) = &opts.report {
        let _guard = lock_run(report)?;
        return write_report(report).map_err(|error| error.to_string());
    }
    if let Some(n) = opts.inline_pages
        && (opts.engines != "pirgano"
            || opts.fixed_fetches
            || opts.fetches != 0
            || !(1..=3).contains(&n)
            || !(1..=20).contains(&opts.top_k)
            || !(200..=20_000).contains(&opts.fetch_tokens))
    {
        return Err("inline pages require pirgano alone, 1..=3 pages, 1..=20 results and a combined budget of 200..=20000 tokens".into());
    }
    let pause = crate::mcp::interval(opts.pause)?;
    if opts.top_k < 1
        || opts.fetches < 0
        || crate::mcp::interval(opts.timeout)?.is_zero()
        || opts.fetch_tokens < 1
    {
        return Err("invalid result count, fetch or timing budget".into());
    }
    let run = opts.out.clone().unwrap_or_else(|| {
        std::env::temp_dir()
            .join("bench-runs")
            .join(Local::now().format("%Y%m%d-%H%M%S").to_string())
    });
    fs::create_dir_all(&run).map_err(|error| error.to_string())?;
    let _guard = lock_run(&run)?;
    let rows_path = run.join("rows.jsonl");
    if rows_path.exists() && !opts.resume {
        return Err(format!(
            "{} already has results: pass --resume or another --out",
            run.display()
        ));
    }
    let suite = dataset::suite(opts.multilingual);
    let mut qs = select(
        &suite.queries,
        &SelectOptions {
            smoke: opts.smoke,
            multilingual: opts.multilingual,
            lang: opts.lang.clone(),
            limit: opts.limit,
            seed: opts.seed,
        },
    );
    if opts.interleave_langs {
        qs = interleave_languages(qs, opts.seed);
    }
    if qs.is_empty() {
        return Err("No queries for that language. Try --multilingual.".into());
    }
    let mut done: HashSet<(String, String)> = HashSet::new();

    let tmp = tempfile::Builder::new()
        .prefix("bench-agents-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let config = EngineConfig {
        engines: &opts.engines,
        bin: &opts.bin,
        free_search: &opts.free_search,
        timeout: opts.timeout,
        web_engines: opts.web_engines,
    };
    let mut engines = make_engines(&config, tmp.path())?;
    let target = engines.iter_mut().find(|e| e.name == "pirgano");
    if opts.duckduckgo || opts.record_providers {
        let target = target.ok_or("provider options require the pirgano engine")?;
        if opts.duckduckgo {
            // Pass an explicit file so a missing preset is a hard configuration error.
            // A config supplied via the environment could fall back to the full pool.
            let path = tmp.path().join("duckduckgo.toml");
            fs::write(&path, DUCKDUCKGO_PRESET).map_err(|e| e.to_string())?;
            let path = path.to_str().ok_or("temporary config path is not UTF-8")?;
            target
                .mcp
                .cmd
                .splice(1..1, ["--config".into(), path.into()]);
            target
                .mcp
                .env
                .remove(std::ffi::OsStr::new("PIRGANO_ENABLE_WEB_ENGINES"));
        }
        if opts.record_providers {
            target.mcp.env.insert(
                "PIRGANO_RECORD_DIR".into(),
                run.join("providers").into_os_string(),
            );
        }
    }

    let names: Vec<String> = engines.iter().map(|e| e.name.clone()).collect();
    let mut meta = Map::new();
    meta.insert(
        "started".into(),
        json!(Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()),
    );
    meta.insert("set_hash".into(), json!(suite.set_hash));
    let collector = std::env::current_exe().map_err(|error| error.to_string())?;
    let collector_hash = file_hash(&collector).map_err(|e| format!("hash collector: {e}"))?;
    meta.insert("collector_sha256".into(), json!(collector_hash));
    if let Some(n) = opts.inline_pages {
        meta.insert("inline_pages".into(), json!(n));
        meta.insert("inline_budget".into(), json!(inline::BUDGET));
        meta.insert("fetch_attribution".into(), json!(inline::ATTRIBUTION));
    } else {
        meta.insert("fetch_attribution".into(), json!("returned_url_v1"));
    }
    meta.insert("multilingual".into(), json!(opts.multilingual));
    meta.insert("queries".into(), json!(qs.len() as i64));
    meta.insert("engines".into(), json!(names));
    meta.insert(
        "baseline".into(),
        json!(names.first().cloned().unwrap_or_default()),
    );
    meta.insert("top_k".into(), json!(opts.top_k));
    meta.insert("fetches".into(), json!(opts.fetches));
    meta.insert("fixed_fetches".into(), json!(opts.fixed_fetches));
    meta.insert("fetch_tokens".into(), json!(opts.fetch_tokens));
    meta.insert("timeout_s".into(), json!(opts.timeout));
    meta.insert("pause_s".into(), json!(opts.pause));
    meta.insert("seed".into(), json!(opts.seed));
    let ids = qs.iter().map(|q| q.id.as_str()).collect::<Vec<_>>();
    meta.insert("selection_sha256".into(), json!(selected_hash(&ids)));
    meta.insert("interleave_langs".into(), json!(opts.interleave_langs));
    meta.insert(
        "web_engines".into(),
        json!(opts.web_engines || opts.duckduckgo),
    );
    meta.insert("record_providers".into(), json!(opts.record_providers));
    meta.insert("duckduckgo_only".into(), json!(opts.duckduckgo));
    if opts.duckduckgo {
        meta.insert(
            "html_preset_sha256".into(),
            json!(format!("{:x}", Sha256::digest(DUCKDUCKGO_PRESET))),
        );
    }
    meta.insert("free_search".into(), json!(opts.free_search));
    meta.insert("context_tokens".into(), Value::Object(Map::new()));
    let mut version_commands: Vec<(&str, Vec<String>)> = Vec::new();
    if names.iter().any(|name| name == "pirgano") {
        let hash = executable_hash(&opts.bin).map_err(|e| format!("hash --bin: {e}"))?;
        meta.insert("pirgano_executable_sha256".into(), json!(hash));
        meta.insert("pirgano_keyless".into(), json!(true));
        meta.insert("harness_retries".into(), json!(0));
        version_commands.push(("pirgano", vec![opts.bin.clone(), "--version".into()]));
    }
    if names.iter().any(|name| name == "free-search") {
        let mut command =
            shlex::split(&opts.free_search).ok_or_else(|| "No closing quotation".to_string())?;
        command.push("--version".into());
        version_commands.push(("free-search", command));
    }
    for (name, command) in version_commands {
        let version = command_version(&command).map_err(|error| error.to_string())?;
        meta.insert(format!("{name}_version"), json!(version));
    }

    let in_flight = run.join(".provider-in-flight");
    let mut search_errors = HashSet::new();
    if (opts.record_providers || opts.inline_pages.is_some())
        && in_flight.try_exists().map_err(|e| e.to_string())?
    {
        return Err("interrupted provider request, refusing to repeat a search".into());
    }
    if rows_path.exists() {
        let original_text =
            fs::read_to_string(run.join("meta.json")).map_err(|error| error.to_string())?;
        let original: Value =
            serde_json::from_str(&original_text).map_err(|error| error.to_string())?;
        for (key, value) in &meta {
            if key == "started" || key == "context_tokens" {
                continue;
            }
            if matches!(
                key.as_str(),
                "interleave_langs" | "fixed_fetches" | "duckduckgo_only" | "record_providers"
            ) && original.get(key).is_none()
                && value.as_bool() == Some(false)
            {
                continue;
            }
            let other = original.get(key).unwrap_or(&Value::Null);
            if !python_eq(value, other) {
                return Err(format!(
                    "Changed {key} on resume. Choose a new --out directory."
                ));
            }
        }
        let started = original.get("started").cloned().unwrap_or(Value::Null);
        meta.insert("started".into(), started);
        let bytes = fs::read(&rows_path).map_err(|error| error.to_string())?;
        let keep = resume_prefix(&bytes);
        let text = std::str::from_utf8(&bytes[..keep]).map_err(|e| e.to_string())?;
        let mut order = PyRandom::new(opts.seed);
        let mut expected =
            (0..ids.len()).flat_map(|_| order.sample_indices(names.len(), names.len()));
        for (i, row) in parse_rows(text, &rows_path)
            .map_err(|e| e.to_string())?
            .iter()
            .enumerate()
        {
            let engine = row["engine"].as_str().ok_or("missing engine on resume")?;
            let qid = row["qid"].as_str().ok_or("missing query ID on resume")?;
            if opts.record_providers
                && engine == "pirgano"
                && row["errors"].as_array().is_some_and(|e| !e.is_empty())
                && serde_json::from_value::<Row>(row.clone()).is_ok_and(|r| no_search_reply(&r))
            {
                search_errors.insert(qid.to_owned());
            }
            if expected.next().is_none_or(|index| names[index] != engine)
                || ids.get(i / names.len()).copied() != Some(qid)
                || !done.insert((engine.to_owned(), qid.to_owned()))
            {
                return Err(format!(
                    "invalid engine or query order on resume at row {}",
                    i + 1
                ));
            }
        }
        if opts.record_providers {
            let finished = |q: &&Query| done.contains(&("pirgano".to_owned(), q.id.clone()));
            let prefix = recorded_prefix(&run, qs.iter().filter(finished), &search_errors)
                .map_err(|e| e.to_string())?;
            if let Some(saved) = original.get("provider_inputs") {
                if saved != &prefix {
                    return Err("provider recording fingerprint changed since collection".into());
                }
            } else if done.len() == ids.len() * names.len() {
                // Crash after the last row was flushed but before finalising the manifest.
                let mut recovered = original.clone();
                recovered["provider_inputs"] = prefix;
                recovered["provider_manifest_recovered"] = json!(true);
                save_recording_metadata(&run, &recovered)?;
            }
        }
        let mut resumes = original["resume_after_rows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !done.is_empty() && done.len() < ids.len() * names.len() {
            resumes.push(json!(done.len()));
        }
        meta.insert("resume_after_rows".into(), json!(resumes));
        if keep != bytes.len() || (keep > 0 && !text.ends_with('\n')) {
            let mut file = OpenOptions::new()
                .append(true)
                .open(&rows_path)
                .map_err(|e| e.to_string())?;
            if keep != bytes.len() {
                eprintln!(
                    "Discarding {} bytes of an interrupted final row",
                    bytes.len() - keep
                );
                file.set_len(keep as u64).map_err(|e| e.to_string())?;
            } else {
                file.write_all(b"\n").map_err(|e| e.to_string())?;
            }
        }
    }

    if done.len() == ids.len() * names.len() {
        return write_report(&run).map_err(|error| error.to_string());
    }
    if opts.record_providers {
        let path = run.join("providers");
        if !rows_path.exists() {
            let mut dir = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                dir.mode(0o700);
            }
            dir.create(path)
                .map_err(|e| format!("creating provider recording directory: {e}"))?;
        }
    }
    let expected_executable = meta.get("pirgano_executable_sha256").cloned();
    meta.entry("resume_after_rows").or_insert_with(|| json!([]));
    for engine in engines.iter_mut() {
        engine.mcp.start().map_err(|error| error.to_string())?;
        if let Some(context) = meta
            .get_mut("context_tokens")
            .and_then(Value::as_object_mut)
        {
            context.insert(engine.name.clone(), json!(engine.mcp.context_tokens));
        }
    }
    let mut metadata = Value::Object(meta);
    fs::write(run.join("meta.json"), dumps(&metadata, true, Some(1)))
        .map_err(|error| error.to_string())?;

    let mut output = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&rows_path)
        .map_err(|error| error.to_string())?;
    let monotonic = Instant::now();
    let mut rng = PyRandom::new(opts.seed);
    let top_k = opts.top_k as usize;
    let fetches = opts.fetches as usize;
    let fetch_tokens = opts.fetch_tokens as usize;
    if (opts.duckduckgo || opts.inline_pages.is_some()) && !done.is_empty() {
        // A resumed process has no memory of the previous engine's pacing slot.
        std::thread::sleep(pause);
    }
    for (index, query) in qs.iter().enumerate() {
        let order = rng.sample_indices(engines.len(), engines.len());
        for &engine_index in &order {
            let name = engines[engine_index].name.clone();
            if done.contains(&(name.clone(), query.id.clone())) {
                continue;
            }
            let mut clock = || monotonic.elapsed().as_secs_f64();
            let recording =
                (opts.record_providers || opts.inline_pages.is_some()) && name == "pirgano";
            if recording {
                fs::File::create_new(&in_flight).map_err(|e| e.to_string())?;
            }
            let row = if let Some(n) = opts.inline_pages {
                inline::query(
                    &mut engines[engine_index].mcp,
                    query,
                    top_k,
                    n,
                    fetch_tokens,
                )
            } else {
                run_query(
                    &mut engines[engine_index],
                    query,
                    top_k,
                    fetches,
                    fetch_tokens,
                    opts.fixed_fetches,
                    &mut clock,
                )
            };
            if opts.record_providers && no_search_reply(&row) {
                search_errors.insert(row.qid.clone());
            }
            let value = row.to_value();
            writeln!(output, "{}", dumps(&value, false, None))
                .map_err(|error| error.to_string())?;
            output.flush().map_err(|error| error.to_string())?;
            if recording {
                fs::remove_file(&in_flight).map_err(|e| e.to_string())?;
            }
            let status = match &row.evidence_at {
                Some(evidence) => format!("ok via {}", evidence.via),
                None => "unsolved".to_string(),
            };
            let errors = if row.errors.is_empty() {
                String::new()
            } else {
                format!(" errors={}", row.errors.len())
            };
            eprintln!(
                "[{}/{}] {} {:<11} {} {}s calls={}{}",
                index + 1,
                qs.len(),
                row.qid,
                row.engine,
                status,
                py_float_repr(row.time_s),
                row.calls,
                errors
            );
        }
        if index + 1 < qs.len() {
            let any_pending = order
                .iter()
                .any(|&i| !done.contains(&(engines[i].name.clone(), query.id.clone())));
            if any_pending && opts.pause > 0.0 {
                std::thread::sleep(pause);
            }
        }
    }
    for engine in engines.iter_mut() {
        engine.mcp.close();
    }
    drop(engines);
    drop(tmp);
    if let Some(expected) = expected_executable
        && !executable_hash(&opts.bin).is_ok_and(|hash| expected == hash)
    {
        // Keep the rows for diagnosis but also prevent a subsequent --report
        // or --resume from quietly accepting an unauditable run.
        fs::rename(run.join("meta.json"), run.join("invalid-meta.json"))
            .map_err(|e| format!("could not quarantine changed executable metadata: {e}"))?;
        return Err("Pírgano executable changed or disappeared during collection".into());
    }
    if opts.record_providers {
        metadata["provider_inputs"] = match recorded_prefix(&run, qs.iter(), &search_errors) {
            Ok(measured) => measured,
            Err(e) => {
                // Preserve a diagnostic report for searches that failed before fusion.
                write_report(&run).map_err(|error| error.to_string())?;
                return Err(format!("cannot replay these provider inputs: {e}"));
            }
        };
        save_recording_metadata(&run, &metadata)?;
    }
    write_report(&run).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{QueryEngine, make_hit};
    use crate::model::{Fetched, Hit};

    struct Fake;

    impl QueryEngine for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn search_only(&self) -> bool {
            false
        }
        fn search(&mut self, _query: &str, _k: usize) -> Result<(Vec<Hit>, String), ToolError> {
            Ok((
                vec![
                    make_hit("a", "https://a.org", "no", None),
                    make_hit("b", "https://b.org", "no", None),
                ],
                "x".repeat(40),
            ))
        }
        fn fetch(
            &mut self,
            url: &str,
            _query: &str,
            _tokens: usize,
        ) -> Result<(Fetched, String), ToolError> {
            if url.contains("a.org") {
                return Err(ToolError::Message("blocked".into()));
            }
            Ok((
                Fetched::new(url, None, "the answer is 6379 in redis".into()),
                "y".repeat(80),
            ))
        }
    }

    #[test]
    fn interleaves_language_order_reproducibly_without_changing_pairs() {
        let suite = dataset::agents_suite();
        let first = interleave_languages(suite.queries.clone(), 1);
        let second = interleave_languages(suite.queries.clone(), 1);
        assert_eq!(
            first.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
            second.iter().map(|q| q.id.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(first.len(), 200);
        for pair in first.chunks(2) {
            assert_eq!(pair[0].intent, pair[1].intent);
            assert_ne!(pair[0].lang, pair[1].lang);
        }
        let en_first = first.chunks(2).filter(|pair| pair[0].lang == "en").count();
        assert_eq!(en_first, 50);

        let languages = dataset::multilingual_suite();
        let mixed = interleave_languages(languages.queries.clone(), 7);
        assert_eq!(mixed.len(), 60);
        let mut first_positions: HashMap<String, usize> = HashMap::new();
        for group in mixed.chunks(6) {
            assert!(group.iter().all(|q| q.intent == group[0].intent));
            let mut seen: Vec<&str> = group.iter().map(|q| q.lang.as_str()).collect();
            seen.sort_unstable();
            assert_eq!(seen, ["de", "en", "es", "fr", "it", "pt"]);
            *first_positions.entry(group[0].lang.clone()).or_default() += 1;
        }
        assert_eq!(first_positions.values().sum::<usize>(), 10);
        assert!(
            first_positions
                .values()
                .all(|count| (1..=2).contains(count))
        );

        let single = select(
            &suite.queries,
            &SelectOptions {
                smoke: false,
                multilingual: false,
                lang: Some("es".into()),
                limit: None,
                seed: 1,
            },
        );
        assert_eq!(
            interleave_languages(single.clone(), 1)
                .iter()
                .map(|q| q.id.as_str())
                .collect::<Vec<_>>(),
            single.iter().map(|q| q.id.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn query_selection_matches_python() {
        let suite = dataset::agents_suite();
        let smoke = select(
            &suite.queries,
            &SelectOptions {
                smoke: true,
                multilingual: false,
                lang: None,
                limit: None,
                seed: 1,
            },
        );
        assert_eq!(
            smoke.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
            ["006-en", "029-es"]
        );
        let limited = select(
            &suite.queries,
            &SelectOptions {
                smoke: false,
                multilingual: false,
                lang: None,
                limit: Some(4),
                seed: 1,
            },
        );
        assert_eq!(limited.len(), 4);
        assert!(limited.iter().all(|q| q.intent == 54 || q.intent == 38));
        let language = select(
            &dataset::multilingual_suite().queries,
            &SelectOptions {
                smoke: false,
                multilingual: true,
                lang: Some("de".into()),
                limit: None,
                seed: 1,
            },
        );
        assert_eq!(language.len(), 10);
        assert!(language.iter().all(|q| q.lang == "de"));
    }

    #[test]
    fn coverage_warnings_are_separate_from_evidence_and_legacy_rows_still_load() {
        struct Degraded;
        impl QueryEngine for Degraded {
            fn name(&self) -> &str {
                "pirgano"
            }
            fn search_only(&self) -> bool {
                true
            }
            fn search(&mut self, _: &str, _: usize) -> Result<(Vec<Hit>, String), ToolError> {
                Ok((
                    vec![],
                    r#"{"results":[],"warnings":["degraded providers: redis 6379"]}"#.into(),
                ))
            }
            fn fetch(
                &mut self,
                _: &str,
                _: &str,
                _: usize,
            ) -> Result<(Fetched, String), ToolError> {
                unreachable!()
            }
        }
        let query = dataset::agents_suite()
            .queries
            .into_iter()
            .find(|q| q.id == "017-en")
            .unwrap();
        let row = run_query(&mut Degraded, &query, 8, 3, 3000, false, &mut || 0.);
        assert!(row.evidence_at.is_none() && row.errors.is_empty());
        let mut stored = row.to_value();
        assert_eq!(
            stored["warnings"],
            json!(["degraded providers: redis 6379"])
        );
        stored.as_object_mut().unwrap().remove("warnings");
        assert!(
            serde_json::from_value::<Row>(stored)
                .unwrap()
                .warnings
                .is_none()
        );
    }

    #[test]
    fn fixed_budget_checks_distinct_pages_and_preserves_the_first_match() {
        struct Partial;
        impl QueryEngine for Partial {
            fn name(&self) -> &str {
                "pirgano"
            }
            fn search_only(&self) -> bool {
                false
            }
            fn search(&mut self, _: &str, _: usize) -> Result<(Vec<Hit>, String), ToolError> {
                Ok((
                    vec![
                        make_hit("proxy", "https://a.org", "port 36379", None),
                        make_hit("same", "https://a.org", "no", None),
                        make_hit("manual", "https://b.org", "no", None),
                        make_hit("extra", "https://c.org", "no", None),
                    ],
                    "{}".into(),
                ))
            }
            fn fetch(
                &mut self,
                url: &str,
                _: &str,
                _: usize,
            ) -> Result<(Fetched, String), ToolError> {
                Ok((
                    Fetched::new(
                        url,
                        None,
                        match url {
                            "https://a.org" => "proxy port 36379",
                            "https://b.org" => "Redis default port 6379",
                            _ => panic!("exceeded fetch budget"),
                        }
                        .into(),
                    ),
                    "{}".into(),
                ))
            }
        }
        let q = dataset::multilingual_suite()
            .queries
            .into_iter()
            .find(|q| q.id == "multi05-es")
            .unwrap();
        let old = run_query(&mut Partial, &q, 8, 2, 3000, false, &mut || 0.);
        let fixed = run_query(&mut Partial, &q, 8, 2, 3000, true, &mut || 0.);
        assert_eq!((old.calls, fixed.calls), (1, 3));
        assert_eq!(old.evidence_at, fixed.evidence_at);
        assert_eq!(fixed.fetched.len(), 2);
        let qs = HashMap::from([(q.id.clone(), q)]);
        let audit = crate::evidence::audit(&[fixed.to_value()], &qs);
        let c = &audit["by_engine"]["pirgano"]["all"];
        assert_eq!(c["recorded_candidates"], 0);
        assert_eq!(c["any_candidate"], 1);
        assert_eq!(
            audit["cases"][0]["alternative"],
            json!({"via":"fetch","source_index":2})
        );
    }

    #[test]
    fn cannot_claim_a_match_after_the_recording_cutoff() {
        let q = dataset::agents_suite()
            .queries
            .into_iter()
            .find(|q| q.id == "017-en")
            .unwrap();
        let row = run_query(&mut Fake, &q, 8, 3, 1, false, &mut || 0.);
        assert!(row.evidence_at.is_none());
        assert!(row.fetched[0].recording_truncated);
        assert_eq!(row.fetched[0].text, "the an");
        let mut page = Fetched::new("source", Some("source"), "沖縄へ".into());
        assert!(page.requested_url.is_none());
        page.limit_recording(3);
        assert!(!page.recording_truncated);
        page.limit_recording(2);
        assert_eq!(page.text, "沖縄");
        assert!(page.recording_truncated);
    }

    #[test]
    fn policy_fake_matches_python_counts() {
        let q = dataset::agents_suite()
            .queries
            .into_iter()
            .find(|q| q.id == "017-en")
            .unwrap();
        let mut ticks = (0..).map(|n| n as f64);
        let row = run_query(&mut Fake, &q, 8, 3, 3000, false, &mut || {
            ticks.next().unwrap()
        });
        assert_eq!((row.calls, row.time_s, row.tokens), (3, 3.0, 30));
        assert_eq!(row.evidence_at.as_ref().unwrap().url, "https://b.org");
        assert_eq!(row.errors, ["fetch: blocked"]);
        let mut questions = HashMap::new();
        questions.insert(q.id.clone(), q);
        let other_value = {
            let mut value = row.to_value();
            value["engine"] = json!("other");
            value["evidence_at"] = Value::Null;
            value
        };
        let summary = summarize(&[row.to_value(), other_value], &questions, "fake");
        assert_eq!(summary["engines"]["fake"]["all"]["solved"], json!(1.0));
        assert_eq!(summary["paired"]["other"]["only_baseline_solved"], json!(1));
    }

    #[test]
    fn offline_report_writes_summary_files() {
        let dir = tempfile::tempdir().unwrap();
        let meta = json!({
            "started": "2026-12-16T00:00:00",
            "set_hash": dataset::AGENTS_SET_HASH,
            "multilingual": false,
            "queries": 1,
            "engines": ["fake"],
            "baseline": "fake",
            "top_k": 8,
            "fetches": 3,
            "fetch_tokens": 3000,
            "timeout_s": 60,
            "pause_s": 2.0,
            "seed": 1,
            "web_engines": false,
            "free_search": "uvx free-search-mcp@1.0.1",
            "context_tokens": {"fake": 12}
        });
        fs::write(dir.path().join("meta.json"), dumps(&meta, true, Some(1))).unwrap();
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
        fs::write(
            dir.path().join("rows.jsonl"),
            dumps(&row, false, None) + "\n",
        )
        .unwrap();
        write_report(dir.path()).unwrap();
        let summary: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("summary.json")).unwrap())
                .unwrap();
        assert_eq!(summary["engines"]["fake"]["all"]["solved"], json!(1.0));
        let markdown_text = fs::read_to_string(dir.path().join("summary.md")).unwrap();
        assert!(markdown_text.contains("# Agent benchmark 2026-12-16T00:00:00"));
        assert!(markdown_text.contains("~12 tokens"));
        assert_eq!(q.id, "017-en");
        for bad in ["".into(), format!("{row}\n{row}"), format!("{row}\n{{")] {
            fs::write(dir.path().join("rows.jsonl"), bad).unwrap();
            assert!(write_report(dir.path()).is_err());
        }
    }
}
