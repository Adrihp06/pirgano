use crate::fixtures::{
    Fixtures, TEXT_LIMIT, default_fixtures_dir, default_project_root, load_fixtures,
    verify_reference,
};
use crate::mcp::McpClient;
use crate::metrics::{ColdResult, Sampler, run_cold, tree_cpu_s, tree_pss_kib};
use crate::scoring::{
    Stats, coverage, payload_metrics, quality_value, rotate, score_result, stats,
    summarize_quality, summarize_rows, summary_markdown,
};
use crate::server::FixtureServer;
use crate::util::{
    Result, allocated_bytes, json_bytes_pretty, sha256_bytes, sha256_file, system_info, utc_now,
    utc_stamp, value_bool, value_f64, value_str, write_json,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub bin: Option<PathBuf>,
    pub fixtures: Option<PathBuf>,
    pub recipe: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub force: bool,
    pub engines: Option<String>,
    pub cold_rounds: i64,
    pub warm_rounds: i64,
    pub warmup: i64,
    pub seed: i64,
    pub timeout: f64,
    pub cold_timeout: f64,
    pub skip_cold: bool,
    pub skip_warm: bool,
    pub skip_quality: bool,
    pub no_results: bool,
}

pub fn resolve_project_root(explicit: Option<&Path>) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(default_project_root)
}

pub fn resolve_bin(project_root: &Path, explicit: Option<&Path>) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| project_root.join("target").join("release").join("pirgano"))
}

pub fn resolve_fixtures(project_root: &Path, explicit: Option<&Path>) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_fixtures_dir(project_root))
}

pub fn resolve_recipe(explicit: Option<&Path>) -> Option<PathBuf> {
    explicit.map(Path::to_path_buf)
}

pub fn write_runtime_config(dir: &Path) -> Result<PathBuf> {
    let path = dir.join("config.toml");
    fs::write(
        &path,
        "[general]\nkeyless=true\n[fetch]\nallow_private_ips=true\nper_domain_rps=1000\n",
    )
    .map_err(|error| format!("cannot write config: {error}"))?;
    Ok(path)
}

pub fn write_quality_recipe(dir: &Path, recipe_text: &str) -> Result<PathBuf> {
    let path = dir.join("recipe-text.toml");
    fs::write(&path, format!("text_chars={TEXT_LIMIT}\n{recipe_text}"))
        .map_err(|error| format!("cannot write quality recipe: {error}"))?;
    Ok(path)
}

pub fn runtime_env(home: &Path, runtime_dir: &Path) -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("HOME".into(), home.display().to_string());
    env.insert(
        "PATH".into(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
    );
    env.insert("LANG".into(), "C.UTF-8".into());
    env.insert("LC_ALL".into(), "C.UTF-8".into());
    env.insert("PIRGANO_KEYLESS".into(), "1".into());
    env.insert("NO_COLOR".into(), "1".into());
    env.insert(
        "XDG_CACHE_HOME".into(),
        home.join(".cache").display().to_string(),
    );
    env.insert(
        "XDG_CONFIG_HOME".into(),
        home.join(".config").display().to_string(),
    );
    env.insert("TMPDIR".into(), runtime_dir.display().to_string());
    env.insert("HTTP_PROXY".into(), String::new());
    env.insert("HTTPS_PROXY".into(), String::new());
    env.insert("ALL_PROXY".into(), String::new());
    env.insert("NO_PROXY".into(), "127.0.0.1,localhost,::1".into());
    env.insert("no_proxy".into(), "127.0.0.1,localhost,::1".into());
    env
}

pub fn detect_version(binary: &Path, project_root: &Path) -> Value {
    let cmd = vec![binary.display().to_string(), "--version".to_string()];
    match run_cold(&cmd, &HashMap::new(), project_root, Duration::from_secs(20)) {
        Ok(result) => {
            let stdout = result.stdout.trim();
            let stderr = result.stderr.trim();
            let version = if !stdout.is_empty() {
                stdout.to_string()
            } else if !stderr.is_empty() {
                stderr.to_string()
            } else {
                "unknown".into()
            };
            json!(version)
        }
        Err(_) => json!("unknown"),
    }
}

fn ensure_out(path: Option<&Path>, force: bool) -> Result<PathBuf> {
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => std::env::temp_dir().join(format!("bench-documents-{}", utc_stamp())),
    };
    if path.exists() {
        if !path.is_dir() {
            return Err(format!(
                "output directory is not a directory: {}",
                path.display()
            ));
        }
        let nonempty = fs::read_dir(&path)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        if nonempty && !force {
            return Err(format!("output directory is not empty: {}", path.display()));
        }
    }
    fs::create_dir_all(&path)
        .map_err(|error| format!("cannot create output directory {}: {error}", path.display()))?;
    Ok(fs::canonicalize(&path).unwrap_or(path))
}

fn parse_cold(cold: &ColdResult) -> (Option<Value>, Option<String>) {
    if cold.timed_out {
        return (None, Some(format!("timeout after {:.1}s", cold.seconds)));
    }
    let text = cold.stdout.trim();
    if text.is_empty() {
        let stderr = cold.stderr.trim();
        let error = if !stderr.is_empty() {
            stderr.to_string()
        } else {
            format!("exit {}", cold.returncode)
        };
        return (None, Some(error));
    }
    let result: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => return (None, Some(format!("bad json: {error}"))),
    };
    if !result.is_object() {
        return (None, Some("result is not an object".into()));
    }
    if cold.returncode == 0 {
        (Some(result), None)
    } else {
        let stderr = cold.stderr.trim();
        let error = if stderr.is_empty() {
            "partial scrape".to_string()
        } else {
            stderr.to_string()
        };
        (Some(result), Some(error))
    }
}

fn parse_worker_envelope(envelope: &Value) -> (Option<Value>, Option<String>) {
    let Some(object) = envelope.as_object() else {
        return (None, Some("invalid worker envelope".into()));
    };
    if object.get("ok").and_then(Value::as_bool) != Some(true) {
        let message = match object.get("error") {
            Some(Value::String(text)) if !text.is_empty() => text.clone(),
            Some(Value::Null) | None => "worker error".into(),
            Some(other) => other.to_string(),
        };
        return (None, Some(message));
    }
    match object.get("result") {
        Some(result) if result.is_object() => (Some(result.clone()), None),
        _ => (None, Some("worker result is not an object".into())),
    }
}

fn truthy_object(value: Option<&Value>) -> Option<&Value> {
    match value {
        Some(value) if value.is_object() => {
            if value.as_object().is_some_and(|object| !object.is_empty()) {
                Some(value)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn zero_metrics() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("payload_chars".into(), Value::from(0u64));
    map.insert("payload_bytes".into(), Value::from(0u64));
    map.insert("tokens_est".into(), Value::from(0u64));
    map
}

fn insert_metrics(map: &mut Map<String, Value>, result: Option<&Value>) {
    let Some(result) = truthy_object(result) else {
        for (key, value) in zero_metrics() {
            map.insert(key, value);
        }
        return;
    };
    let metrics = payload_metrics(result);
    map.insert(
        "payload_chars".into(),
        Value::from(metrics.payload_chars as u64),
    );
    map.insert(
        "payload_bytes".into(),
        Value::from(metrics.payload_bytes as u64),
    );
    map.insert("tokens_est".into(), Value::from(metrics.tokens_est as u64));
}

#[derive(Clone, Copy)]
pub struct Launch<'a> {
    pub bin: &'a Path,
    pub config: &'a Path,
    pub env: &'a HashMap<String, String>,
    pub project_root: &'a Path,
    pub timeout: Duration,
}

fn cold_row(
    fixtures: &Fixtures,
    scenario: &crate::fixtures::Scenario,
    round: usize,
    base: &str,
    Launch {
        bin,
        config,
        env,
        project_root,
        timeout,
    }: Launch<'_>,
    no_results: bool,
) -> Result<Value> {
    let url = scenario.url(base);
    let cmd = vec![
        bin.display().to_string(),
        "-c".into(),
        config.display().to_string(),
        "scrape".into(),
        url,
        "--recipe".into(),
        fixtures.recipe_path.display().to_string(),
    ];
    let cold = run_cold(&cmd, env, project_root, timeout).unwrap_or_else(|error| ColdResult {
        seconds: 0.0,
        cpu_s: 0.0,
        peak_pss_kib: None,
        returncode: -1,
        stdout: String::new(),
        stderr: error,
        timed_out: false,
    });
    let (result, error) = parse_cold(&cold);
    let quality = truthy_object(result.as_ref())
        .and_then(|result| score_result(fixtures, scenario, Some(result)));
    let quality_value = quality
        .as_ref()
        .map(|score| quality_value(score, None))
        .unwrap_or(Value::Null);
    let mut row = Map::new();
    row.insert("engine".into(), Value::String("pirgano".into()));
    row.insert("mode".into(), Value::String("cold".into()));
    row.insert("scenario".into(), Value::String(scenario.name.clone()));
    row.insert("kind".into(), Value::String(scenario.kind.clone()));
    row.insert("round".into(), Value::from(round as u64));
    row.insert("ok".into(), Value::Bool(error.is_none()));
    row.insert("seconds".into(), Value::from(cold.seconds));
    row.insert("cpu_s".into(), Value::from(cold.cpu_s));
    row.insert(
        "peak_pss_kib".into(),
        cold.peak_pss_kib.map(Value::from).unwrap_or(Value::Null),
    );
    row.insert("returncode".into(), Value::from(cold.returncode));
    row.insert(
        "error".into(),
        error.map(Value::String).unwrap_or(Value::Null),
    );
    row.insert("quality".into(), quality_value);
    insert_metrics(&mut row, result.as_ref());
    if !no_results && let Some(result) = result {
        row.insert("result".into(), result);
    }
    Ok(Value::Object(row))
}

pub struct WarmRuntime {
    client: McpClient,
    sampler: Option<Sampler>,
    timeout: Duration,
    speed_recipe: Value,
    quality_recipe: Value,
    startup_s: f64,
    startup_peak_pss_kib: Option<u64>,
    baseline_pss_kib: Option<u64>,
    baseline_cpu_s: Option<f64>,
    context_chars: usize,
    ready_versions: Value,
    restarts: usize,
}

impl WarmRuntime {
    pub fn start(
        Launch {
            bin,
            config,
            env,
            project_root,
            timeout,
        }: Launch<'_>,
        speed_recipe: Value,
        quality_recipe: Value,
        versions: Value,
    ) -> Result<Self> {
        let started = Instant::now();
        let cmd = vec![
            bin.display().to_string(),
            "-c".into(),
            config.display().to_string(),
            "mcp".into(),
            "--full".into(),
        ];
        let mut client = McpClient::open(&cmd, env, project_root, timeout)?;
        let pid = client.pid();
        let mut sampler = Sampler::new(pid, Duration::from_millis(50));
        sampler.start();
        let (_init, _tools, context_chars) = client.initialize()?;
        let startup_s = started.elapsed().as_secs_f64();
        let baseline_pss_kib = tree_pss_kib(pid, None);
        let startup_peak_pss_kib = sampler.peak().or(baseline_pss_kib);
        let baseline_cpu_s = tree_cpu_s(pid, None);
        sampler.reset();
        Ok(Self {
            client,
            sampler: Some(sampler),
            timeout,
            speed_recipe,
            quality_recipe,
            startup_s,
            startup_peak_pss_kib,
            baseline_pss_kib,
            baseline_cpu_s,
            context_chars,
            ready_versions: versions,
            restarts: 0,
        })
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn call(
        &mut self,
        url: &str,
        text: bool,
    ) -> Result<(f64, Option<f64>, Value, Option<u64>)> {
        if self.client.dead() {
            return Err("engine is not running".into());
        }
        let pid = self.client.pid();
        let cpu_before = tree_cpu_s(pid, None);
        let started = Instant::now();
        let recipe = if text {
            self.quality_recipe.clone()
        } else {
            self.speed_recipe.clone()
        };
        let content = self
            .client
            .call("web_scrape", json!({"url": url, "recipe": recipe}))?;
        let seconds = started.elapsed().as_secs_f64();
        let cpu_after = tree_cpu_s(pid, None);
        let cpu = match (cpu_before, cpu_after) {
            (Some(before), Some(after)) if after >= before => Some(after - before),
            (Some(_), Some(_)) => Some(0.0),
            _ => None,
        };
        let pss = tree_pss_kib(pid, None);
        let result: Value =
            serde_json::from_str(&content).map_err(|error| format!("bad json: {error}"))?;
        Ok((seconds, cpu, json!({"ok": true, "result": result}), pss))
    }

    pub fn startup(&self) -> (f64, Option<u64>, Option<u64>, usize) {
        (
            self.startup_s,
            self.startup_peak_pss_kib,
            self.baseline_pss_kib,
            self.context_chars,
        )
    }

    pub fn baseline_cpu_s(&self) -> Option<f64> {
        self.baseline_cpu_s
    }

    pub fn ready_versions(&self) -> Value {
        self.ready_versions.clone()
    }

    pub fn restarts(&self) -> usize {
        self.restarts
    }

    pub fn working_peak(&self) -> Option<u64> {
        self.sampler.as_ref().and_then(Sampler::peak)
    }

    pub fn working_median(&self) -> Option<f64> {
        self.sampler.as_ref().and_then(Sampler::median)
    }

    pub fn working_cpu(&self) -> Option<f64> {
        let pid = self.client.pid();
        let end = tree_cpu_s(pid, None);
        match (self.baseline_cpu_s, end) {
            (Some(baseline), Some(end)) if end >= baseline => Some(end - baseline),
            (Some(_), Some(_)) => Some(0.0),
            _ => None,
        }
    }

    pub fn close(&mut self) {
        if let Some(sampler) = self.sampler.as_mut() {
            sampler.stop();
        }
        self.client.close();
    }
}

fn warm_row(
    fixtures: &Fixtures,
    scenario: &crate::fixtures::Scenario,
    round: usize,
    text: bool,
    runtime: &mut WarmRuntime,
    base: &str,
    no_results: bool,
) -> Value {
    let url = scenario.url(base);
    let call = runtime.call(&url, text);
    let (seconds, cpu, result, error, pss) = match call {
        Ok((seconds, cpu, envelope, pss)) => {
            let (result, error) = parse_worker_envelope(&envelope);
            (Some(seconds), cpu, result, error, pss)
        }
        Err(failure) => (None, None, None, Some(failure), None),
    };
    let quality = truthy_object(result.as_ref())
        .and_then(|result| score_result(fixtures, scenario, Some(result)));
    let coverage_result = if text {
        coverage(result.as_ref(), fixtures, scenario)
    } else {
        None
    };
    let quality_json = match (&quality, &coverage_result) {
        (Some(score), Some(cov)) => quality_value(score, Some(cov)),
        (Some(score), None) => quality_value(score, None),
        _ => Value::Null,
    };
    let mut row = Map::new();
    row.insert("engine".into(), Value::String("pirgano".into()));
    row.insert("mode".into(), Value::String("warm".into()));
    row.insert("scenario".into(), Value::String(scenario.name.clone()));
    row.insert("kind".into(), Value::String(scenario.kind.clone()));
    row.insert("round".into(), Value::from(round as u64));
    row.insert("ok".into(), Value::Bool(error.is_none()));
    row.insert(
        "seconds".into(),
        seconds.map(Value::from).unwrap_or(Value::Null),
    );
    row.insert("cpu_s".into(), cpu.map(Value::from).unwrap_or(Value::Null));
    row.insert(
        "pss_kib".into(),
        pss.map(Value::from).unwrap_or(Value::Null),
    );
    row.insert(
        "error".into(),
        error.map(Value::String).unwrap_or(Value::Null),
    );
    row.insert("quality".into(), quality_json);
    insert_metrics(&mut row, result.as_ref());
    row.insert("text".into(), Value::Bool(text));
    if !no_results && let Some(result) = result {
        row.insert("result".into(), result);
    }
    Value::Object(row)
}

fn write_row(stream: &mut BufWriter<File>, row: &Value, strip_result: bool) -> Result<()> {
    let line = if strip_result {
        let mut clone = row.clone();
        if let Some(object) = clone.as_object_mut() {
            object.remove("result");
        }
        serde_json::to_string(&clone)
    } else {
        serde_json::to_string(row)
    }
    .map_err(|error| format!("cannot serialize row: {error}"))?;
    writeln!(stream, "{line}").map_err(|error| format!("cannot write row: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("cannot flush row: {error}"))
}

fn stats_of_values(values: Vec<Option<f64>>) -> Value {
    stats(&values).map_or(Value::Null, |value: Stats| value.to_json())
}

fn scenario_summary(rows: &[Value]) -> Result<Value> {
    let mut grouped: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    for row in rows {
        let mode = value_str(row, "mode").unwrap_or("").to_string();
        let scenario = value_str(row, "scenario").unwrap_or("").to_string();
        grouped
            .entry((mode, scenario))
            .or_default()
            .push(row.clone());
    }
    let mut summary = Vec::new();
    for ((mode, scenario), group) in grouped {
        let ok_rows: Vec<&Value> = group
            .iter()
            .filter(|row| value_bool(row, "ok") == Some(true))
            .collect();
        let seconds = stats_of_values(group.iter().map(|row| value_f64(row, "seconds")).collect());
        let cpu = stats_of_values(ok_rows.iter().map(|row| value_f64(row, "cpu_s")).collect());
        let peak = stats_of_values(
            ok_rows
                .iter()
                .map(|row| value_f64(row, "peak_pss_kib"))
                .collect(),
        );
        let payload = stats_of_values(
            ok_rows
                .iter()
                .map(|row| value_f64(row, "payload_bytes"))
                .collect(),
        );
        let tokens = stats_of_values(
            ok_rows
                .iter()
                .map(|row| value_f64(row, "tokens_est"))
                .collect(),
        );
        let mut entry = Map::new();
        entry.insert("mode".into(), Value::String(mode));
        entry.insert("scenario".into(), Value::String(scenario));
        entry.insert(
            "ok_rate".into(),
            Value::from(ok_rows.len() as f64 / group.len() as f64),
        );
        entry.insert("seconds".into(), seconds);
        entry.insert("cpu_s".into(), cpu);
        entry.insert("peak_pss_kib".into(), peak);
        entry.insert("payload_bytes".into(), payload);
        entry.insert("tokens_est".into(), tokens);
        summary.push(Value::Object(entry));
    }
    Ok(Value::Array(summary))
}

pub fn run(opts: RunOptions) -> Result<i32> {
    if opts.cold_rounds < 0 || opts.warm_rounds < 0 || opts.warmup < 0 {
        return Err("round counts and warmup must be non-negative".into());
    }
    if opts.timeout <= 0.0 || opts.cold_timeout <= 0.0 {
        return Err("timeouts must be positive".into());
    }
    let project_root = resolve_project_root(opts.project_root.as_deref());
    let fixtures_dir = resolve_fixtures(&project_root, opts.fixtures.as_deref());
    let recipe_override = resolve_recipe(opts.recipe.as_deref());
    let fixtures = load_fixtures(
        &fixtures_dir,
        &project_root,
        recipe_override.as_deref(),
        true,
    )?;
    verify_reference(&fixtures)?;
    let out = ensure_out(opts.out.as_deref(), opts.force)?;
    let mut warnings: Vec<String> = Vec::new();
    let mut run_pirgano = true;
    if let Some(engines) = opts.engines.as_deref() {
        let requested: Vec<&str> = engines
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        if !requested.is_empty() {
            for name in &requested {
                if *name != "pirgano" {
                    warnings.push(format!(
                        "{name} skipped: native bench-documents only implements the pirgano arm"
                    ));
                }
            }
            run_pirgano = requested.contains(&"pirgano");
        }
    }
    if !run_pirgano {
        return Err("no engines available".into());
    }
    let bin = resolve_bin(&project_root, opts.bin.as_deref());
    if !bin.is_file() {
        return Err("no engines available: Pirgano binary not found".into());
    }
    let bin = fs::canonicalize(&bin).unwrap_or(bin);
    let versions = detect_version(&bin, &project_root);
    let footprint_bytes = allocated_bytes(&bin);
    let mut footprint = Map::new();
    footprint.insert("binary".into(), Value::from(footprint_bytes));
    let cold_rounds = opts.cold_rounds as usize;
    let warm_rounds = opts.warm_rounds as usize;
    let warmup = opts.warmup as usize;
    let seed = opts.seed as u64;
    let mut skip_quality = opts.skip_quality;
    if opts.skip_warm && !skip_quality {
        warnings.push("quality skipped because warm engines are disabled".into());
        skip_quality = true;
    }
    let started_utc = utc_now();
    let started = Instant::now();
    let mut server = FixtureServer::new(&fixtures)?;
    server.start();
    let runtime_temp = tempfile::Builder::new()
        .prefix("bench-documents-runtime-")
        .tempdir()
        .map_err(|error| format!("cannot create runtime directory: {error}"))?;
    let runtime_dir = runtime_temp.path();
    let home = runtime_dir.join("home");
    fs::create_dir_all(home.join(".cache"))
        .and_then(|_| fs::create_dir_all(home.join(".config")))
        .map_err(|error| format!("cannot create runtime home: {error}"))?;
    let config = write_runtime_config(runtime_dir)?;
    let _quality_recipe_path = write_quality_recipe(runtime_dir, &fixtures.recipe_text)?;
    let speed_recipe_json = fixtures.recipe_json(false)?;
    let quality_recipe_json = fixtures.recipe_json(true)?;
    let env = runtime_env(&home, runtime_dir);
    let rows_path = out.join("rows.jsonl");
    let quality_path = out.join("quality.jsonl");
    let rows_file =
        File::create(&rows_path).map_err(|error| format!("cannot create rows.jsonl: {error}"))?;
    let quality_file = File::create(&quality_path)
        .map_err(|error| format!("cannot create quality.jsonl: {error}"))?;
    let mut rows_stream = BufWriter::new(rows_file);
    let mut quality_stream = BufWriter::new(quality_file);
    let mut rows: Vec<Value> = Vec::new();
    let mut quality_rows: Vec<Value> = Vec::new();
    let mut meta_engine = Map::new();
    meta_engine.insert("name".into(), Value::String("pirgano".into()));
    meta_engine.insert("kind".into(), Value::String("pirgano".into()));
    meta_engine.insert("mode".into(), Value::Null);
    meta_engine.insert("versions".into(), json!({"pirgano": versions}));
    meta_engine.insert("footprint".into(), Value::Object(footprint.clone()));
    meta_engine.insert("footprint_bytes".into(), Value::from(footprint_bytes));
    meta_engine.insert("startup_s".into(), Value::Null);
    meta_engine.insert("startup_peak_pss_kib".into(), Value::Null);
    meta_engine.insert("baseline_pss_kib".into(), Value::Null);
    meta_engine.insert("working_peak_pss_kib".into(), Value::Null);
    meta_engine.insert("working_median_pss_kib".into(), Value::Null);
    meta_engine.insert("run_cpu_s".into(), Value::Null);
    meta_engine.insert("context_chars".into(), Value::Null);
    meta_engine.insert("context_tokens_est".into(), Value::Null);
    meta_engine.insert("restarts".into(), Value::from(0u64));
    meta_engine.insert("error".into(), Value::String(String::new()));
    let base = server.base();
    let cold_timeout = Duration::from_secs_f64(opts.cold_timeout);
    if !opts.skip_cold && cold_rounds > 0 {
        for round in 0..cold_rounds {
            let scenarios = rotate(&fixtures.scenarios, seed.wrapping_add(round as u64));
            for scenario in &scenarios {
                let row = cold_row(
                    &fixtures,
                    scenario,
                    round,
                    &base,
                    Launch {
                        bin: &bin,
                        config: &config,
                        env: &env,
                        project_root: &project_root,
                        timeout: cold_timeout,
                    },
                    opts.no_results,
                )?;
                let ok = value_bool(&row, "ok").unwrap_or(false);
                let seconds = value_f64(&row, "seconds").unwrap_or(0.0);
                write_row(&mut rows_stream, &row, false)?;
                rows.push(row);
                println!(
                    "cold {:<10} {:<20} {:.3}s ok={ok}",
                    "pirgano", scenario.name, seconds
                );
            }
        }
    }
    let mut runtime_opt: Option<WarmRuntime> = None;
    if !opts.skip_warm && (warm_rounds > 0 || !skip_quality) {
        let warm_timeout = Duration::from_secs_f64(opts.timeout);
        match WarmRuntime::start(
            Launch {
                bin: &bin,
                config: &config,
                env: &env,
                project_root: &project_root,
                timeout: warm_timeout,
            },
            speed_recipe_json,
            quality_recipe_json,
            json!({"pirgano": versions}),
        ) {
            Ok(runtime) => {
                let (startup_s, startup_peak, baseline_pss, context_chars) = runtime.startup();
                let context_tokens = context_chars / 4;
                meta_engine.insert("startup_s".into(), Value::from(startup_s));
                meta_engine.insert(
                    "startup_peak_pss_kib".into(),
                    startup_peak.map(Value::from).unwrap_or(Value::Null),
                );
                meta_engine.insert(
                    "baseline_pss_kib".into(),
                    baseline_pss.map(Value::from).unwrap_or(Value::Null),
                );
                meta_engine.insert("context_chars".into(), Value::from(context_chars as u64));
                meta_engine.insert(
                    "context_tokens_est".into(),
                    Value::from(context_tokens as u64),
                );
                meta_engine.insert("ready_versions".into(), runtime.ready_versions());
                println!("warm {:<10} started in {:.3}s", "pirgano", startup_s);
                runtime_opt = Some(runtime);
            }
            Err(failure) => {
                meta_engine.insert("error".into(), Value::String(failure.clone()));
                warnings.push(format!("pirgano warm startup failed: {failure}"));
            }
        }
    }
    if let Some(runtime) = runtime_opt.as_mut() {
        if warmup > 0 {
            let warmup_scenario = &fixtures.scenarios[0];
            for _ in 0..warmup {
                if let Err(failure) = runtime.call(&warmup_scenario.url(&base), false) {
                    warnings.push(format!("pirgano warmup failed: {failure}"));
                }
            }
        }
        if warm_rounds > 0 {
            for round in 0..warm_rounds {
                let scenarios = rotate(&fixtures.scenarios, seed.wrapping_add(200 + round as u64));
                for scenario in &scenarios {
                    let row = warm_row(
                        &fixtures,
                        scenario,
                        round,
                        false,
                        runtime,
                        &base,
                        opts.no_results,
                    );
                    let ok = value_bool(&row, "ok").unwrap_or(false);
                    let seconds = value_f64(&row, "seconds");
                    write_row(&mut rows_stream, &row, false)?;
                    rows.push(row);
                    let seconds_text = seconds
                        .map(|value| format!("{value:.3}"))
                        .unwrap_or_else(|| "nan".into());
                    println!(
                        "warm {:<10} {:<20} {seconds_text}s ok={ok}",
                        "pirgano", scenario.name
                    );
                }
            }
        }
        meta_engine.insert(
            "working_peak_pss_kib".into(),
            runtime
                .working_peak()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        meta_engine.insert(
            "working_median_pss_kib".into(),
            runtime
                .working_median()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        meta_engine.insert(
            "run_cpu_s".into(),
            runtime
                .working_cpu()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        meta_engine.insert("restarts".into(), Value::from(runtime.restarts() as u64));
        if !skip_quality {
            let scenarios = rotate(&fixtures.scenarios, seed.wrapping_add(400));
            for scenario in &scenarios {
                let row = warm_row(
                    &fixtures,
                    scenario,
                    0,
                    true,
                    runtime,
                    &base,
                    opts.no_results,
                );
                quality_rows.push(row.clone());
                write_row(&mut quality_stream, &row, true)?;
            }
            println!("quality {:<10} done", "pirgano");
        }
        runtime.close();
    }
    drop(rows_stream);
    drop(quality_stream);
    let finished_utc = utc_now();
    let duration_s = started.elapsed().as_secs_f64();
    let cold_rows: Vec<Value> = rows
        .iter()
        .filter(|row| value_str(row, "mode") == Some("cold"))
        .cloned()
        .collect();
    let warm_rows: Vec<Value> = rows
        .iter()
        .filter(|row| value_str(row, "mode") == Some("warm"))
        .cloned()
        .collect();
    let cold_summary = summarize_rows(&cold_rows);
    let warm_summary = summarize_rows(&warm_rows);
    let quality_source: Vec<Value> = if !quality_rows.is_empty() {
        quality_rows.clone()
    } else {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in &rows {
            if let Some(scenario) = value_str(row, "scenario")
                && seen.insert(scenario.to_string())
            {
                out.push(row.clone());
            }
        }
        out
    };
    let quality_summary = summarize_quality(&quality_source);
    let by_scenario = scenario_summary(&rows)?;
    let mut error_counts: Vec<(String, usize)> = Vec::new();
    for row in &rows {
        if let Some(error) = value_str(row, "error")
            && !error.is_empty()
        {
            if let Some(entry) = error_counts.iter_mut().find(|(text, _)| text == error) {
                entry.1 += 1;
            } else {
                error_counts.push((error.to_string(), 1));
            }
        }
    }
    error_counts.sort_by_key(|a| std::cmp::Reverse(a.1));
    let errors_json: Vec<Value> = error_counts
        .into_iter()
        .map(|(error, count)| json!({"error": error, "count": count}))
        .collect();
    let mut entry = Map::new();
    entry.insert("name".into(), Value::String("pirgano".into()));
    entry.insert("kind".into(), Value::String("pirgano".into()));
    entry.insert("mode".into(), Value::Null);
    entry.insert(
        "versions".into(),
        meta_engine
            .get("versions")
            .cloned()
            .unwrap_or_else(|| json!({})),
    );
    entry.insert("footprint".into(), Value::Object(footprint));
    entry.insert("footprint_bytes".into(), Value::from(footprint_bytes));
    entry.insert("cold".into(), cold_summary);
    entry.insert("warm".into(), warm_summary);
    entry.insert("quality".into(), quality_summary);
    entry.insert("by_scenario".into(), by_scenario);
    for (key, value) in &meta_engine {
        if matches!(
            key.as_str(),
            "name" | "kind" | "mode" | "versions" | "footprint" | "footprint_bytes"
        ) {
            continue;
        }
        entry.insert(key.clone(), value.clone());
    }
    entry.insert("errors".into(), Value::Array(errors_json));
    let metrics = json!({"schema": 1, "engines": [Value::Object(entry.clone())]});
    let binary_hash = sha256_file(&bin).ok();
    let mut fixture_hashes = Map::new();
    for (name, meta) in &fixtures.manifest_files {
        fixture_hashes.insert(
            name.clone(),
            meta.get("sha256").cloned().unwrap_or(Value::Null),
        );
    }
    let self_hash = std::env::current_exe()
        .ok()
        .and_then(|path| sha256_file(&path).ok());
    let mut hashes = Map::new();
    hashes.insert(
        "binary".into(),
        binary_hash.map(Value::String).unwrap_or(Value::Null),
    );
    hashes.insert(
        "recipe".into(),
        Value::String(fixtures.recipe_sha256.clone()),
    );
    hashes.insert("fixtures".into(), Value::Object(fixture_hashes));
    let mut scripts = Map::new();
    scripts.insert(
        "harness".into(),
        self_hash.map(Value::String).unwrap_or(Value::Null),
    );
    scripts.insert("worker".into(), Value::Null);
    scripts.insert("fixtures".into(), Value::Null);
    hashes.insert("scripts".into(), Value::Object(scripts));
    let mut settings = Map::new();
    settings.insert("seed".into(), Value::from(opts.seed));
    settings.insert("cold_rounds".into(), Value::from(cold_rounds as u64));
    settings.insert("warm_rounds".into(), Value::from(warm_rounds as u64));
    settings.insert("warmup".into(), Value::from(warmup as u64));
    settings.insert("timeout_s".into(), Value::from(opts.timeout));
    settings.insert("cold_timeout_s".into(), Value::from(opts.cold_timeout));
    settings.insert("text_limit".into(), Value::from(TEXT_LIMIT as u64));
    settings.insert("engines".into(), json!(["pirgano"]));
    let mut fixtures_meta = Map::new();
    fixtures_meta.insert(
        "documents".into(),
        Value::Array(
            fixtures
                .docs
                .iter()
                .map(|doc| Value::String(doc.id.clone()))
                .collect(),
        ),
    );
    fixtures_meta.insert(
        "listings".into(),
        Value::Array(
            fixtures
                .listings
                .iter()
                .map(|listing| Value::String(listing.name.clone()))
                .collect(),
        ),
    );
    fixtures_meta.insert(
        "scenarios".into(),
        Value::Array(
            fixtures
                .scenarios
                .iter()
                .map(|scenario| Value::String(scenario.name.clone()))
                .collect(),
        ),
    );
    fixtures_meta.insert(
        "source".into(),
        Value::String(fixtures.reference.source.clone()),
    );
    let request_counts = server.request_counts();
    let mut requests = Map::new();
    let mut total_requests = 0u64;
    for (path, count) in request_counts {
        total_requests += count;
        requests.insert(path, Value::from(count));
    }
    let mut server_meta = Map::new();
    server_meta.insert("requests".into(), Value::Object(requests));
    server_meta.insert("total".into(), Value::from(total_requests));
    let limits = vec![
        "Five notices and two complete daily listings; exact-string rubric.".to_string(),
        "Loopback HTTP only; no external network, robots variation or rate limits.".to_string(),
        "PSS is sampled, not a hard maximum; very short cold processes may be undercounted.".to_string(),
        "Token counts are characters // 4, not a tokenizer.".to_string(),
        "Coverage is lexical five-word overlap with the official HTML body.".to_string(),
        "Playwright uses pypdf and disables JavaScript and page subresources.".to_string(),
        "Native Rust Pírgano-only replacement; Python, LangChain and Playwright arms and the worker protocol are not implemented.".to_string(),
        "Seeded rotation uses a native PRNG, so ordering for a given seed can differ from Python random.Random.".to_string(),
    ];
    let mut meta = Map::new();
    meta.insert("schema".into(), Value::from(1u64));
    meta.insert("benchmark_version".into(), Value::from(1u64));
    meta.insert("started_utc".into(), Value::String(started_utc));
    meta.insert("finished_utc".into(), Value::String(finished_utc));
    meta.insert("duration_s".into(), Value::from(duration_s));
    meta.insert("machine".into(), system_info());
    meta.insert("settings".into(), Value::Object(settings));
    meta.insert("hashes".into(), Value::Object(hashes));
    meta.insert("fixtures".into(), Value::Object(fixtures_meta));
    meta.insert("server".into(), Value::Object(server_meta));
    meta.insert(
        "warnings".into(),
        Value::Array(warnings.into_iter().map(Value::String).collect()),
    );
    meta.insert(
        "limits".into(),
        Value::Array(limits.into_iter().map(Value::String).collect()),
    );
    let meta_value = Value::Object(meta);
    write_json(&out.join("meta.json"), &meta_value)?;
    write_json(&out.join("summary.json"), &metrics)?;
    let markdown = summary_markdown(&meta_value, &metrics);
    fs::write(out.join("summary.md"), markdown)
        .map_err(|error| format!("cannot write summary.md: {error}"))?;
    let failed_rows = rows
        .iter()
        .filter(|row| value_bool(row, "ok") != Some(true))
        .count()
        + quality_rows
            .iter()
            .filter(|row| value_bool(row, "ok") != Some(true))
            .count();
    println!("results in {}", out.display());
    println!(
        "{} timed rows, {} quality rows, {} failed rows",
        rows.len(),
        quality_rows.len(),
        failed_rows
    );
    server.stop();
    Ok(if failed_rows > 0 { 1 } else { 0 })
}

pub fn run_summary_markdown_test(meta: &Value, metrics: &Value) -> String {
    summary_markdown(meta, metrics)
}

pub fn hash_bytes_for_test(data: &[u8]) -> String {
    sha256_bytes(data)
}

pub fn pretty_for_test(data: &Value) -> Result<Vec<u8>> {
    json_bytes_pretty(data)
}

pub fn warm_started_flag(started: bool) -> bool {
    started
}

#[derive(Clone, Debug)]
pub struct VerifyOptions {
    pub bin: Option<PathBuf>,
    pub fixtures: Option<PathBuf>,
    pub recipe: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub timeout: f64,
    pub cold_timeout: f64,
}

pub fn verify(opts: VerifyOptions) -> Result<i32> {
    if opts.timeout <= 0.0 || opts.cold_timeout <= 0.0 {
        return Err("timeouts must be positive".into());
    }
    let project_root = resolve_project_root(opts.project_root.as_deref());
    let fixtures_dir = resolve_fixtures(&project_root, opts.fixtures.as_deref());
    let recipe_override = resolve_recipe(opts.recipe.as_deref());
    let fixtures = load_fixtures(
        &fixtures_dir,
        &project_root,
        recipe_override.as_deref(),
        true,
    )?;
    verify_reference(&fixtures)?;
    let bin = resolve_bin(&project_root, opts.bin.as_deref());
    if !bin.is_file() {
        return Err(format!("Pirgano binary not found: {}", bin.display()));
    }
    let bin = fs::canonicalize(&bin).unwrap_or(bin);
    let mut server = FixtureServer::new(&fixtures)?;
    server.start();
    let runtime_temp = tempfile::Builder::new()
        .prefix("bench-documents-verify-")
        .tempdir()
        .map_err(|error| format!("cannot create runtime directory: {error}"))?;
    let runtime_dir = runtime_temp.path();
    let home = runtime_dir.join("home");
    fs::create_dir_all(home.join(".cache"))
        .and_then(|_| fs::create_dir_all(home.join(".config")))
        .map_err(|error| format!("cannot create runtime home: {error}"))?;
    let config = write_runtime_config(runtime_dir)?;
    let _quality_recipe_path = write_quality_recipe(runtime_dir, &fixtures.recipe_text)?;
    let speed_recipe_json = fixtures.recipe_json(false)?;
    let quality_recipe_json = fixtures.recipe_json(true)?;
    let env = runtime_env(&home, runtime_dir);
    let base = server.base();
    let cold_timeout = Duration::from_secs_f64(opts.cold_timeout);
    let mut failures = 0usize;
    for scenario in &fixtures.scenarios {
        let url = scenario.url(&base);
        let cmd = vec![
            bin.display().to_string(),
            "-c".into(),
            config.display().to_string(),
            "scrape".into(),
            url,
            "--recipe".into(),
            fixtures.recipe_path.display().to_string(),
        ];
        let cold = run_cold(&cmd, &env, &project_root, cold_timeout)?;
        let (result, error) = parse_cold(&cold);
        let score = truthy_object(result.as_ref())
            .and_then(|result| score_result(&fixtures, scenario, Some(result)));
        let truncated = result
            .as_ref()
            .and_then(|value| value.get("truncated"))
            .and_then(Value::as_bool);
        let ok = error.is_none()
            && cold.returncode == 0
            && truncated == Some(false)
            && score.as_ref().is_some_and(|value| value.complete);
        if !ok {
            failures += 1;
        }
        let fields_ok = score.as_ref().map(|value| value.fields_ok).unwrap_or(0);
        let fields_total = score.as_ref().map(|value| value.fields_total).unwrap_or(0);
        let titles_ok = score.as_ref().map(|value| value.titles_ok).unwrap_or(0);
        let titles_total = score
            .as_ref()
            .map(|value| value.titles_expected)
            .unwrap_or(0);
        println!(
            "verify cold {:<20} ok={ok} fields={fields_ok}/{fields_total} titles={titles_ok}/{titles_total} {:.3}s",
            scenario.name, cold.seconds
        );
        if let Some(error) = error {
            eprintln!("  error: {error}");
        }
    }
    let mut runtime = WarmRuntime::start(
        Launch {
            bin: &bin,
            config: &config,
            env: &env,
            project_root: &project_root,
            timeout: Duration::from_secs_f64(opts.timeout),
        },
        speed_recipe_json,
        quality_recipe_json,
        detect_version(&bin, &project_root),
    )?;
    let mut warm_ok = true;
    for scenario in &fixtures.scenarios {
        let url = scenario.url(&base);
        match runtime.call(&url, true) {
            Ok((seconds, _cpu, envelope, _pss)) => {
                let (result, error) = parse_worker_envelope(&envelope);
                let score = truthy_object(result.as_ref())
                    .and_then(|result| score_result(&fixtures, scenario, Some(result)));
                let cov = coverage(result.as_ref(), &fixtures, scenario);
                let complete = score.as_ref().is_some_and(|value| value.complete);
                let covered = cov.as_ref().is_some_and(|value| {
                    value.coverage_num > 0 && value.texts_found == value.texts_expected
                });
                let ok = error.is_none() && complete && covered;
                if !ok {
                    failures += 1;
                    warm_ok = false;
                }
                let numerator = cov.as_ref().map(|value| value.coverage_num).unwrap_or(0);
                let denominator = cov.as_ref().map(|value| value.coverage_den).unwrap_or(0);
                let ratio = if denominator > 0 {
                    format!("{:.2}%", numerator as f64 / denominator as f64 * 100.0)
                } else {
                    "n/a".into()
                };
                println!(
                    "verify warm {:<20} ok={ok} coverage={numerator}/{denominator} ({ratio}) {:.3}s",
                    scenario.name, seconds
                );
                if let Some(error) = error {
                    eprintln!("  error: {error}");
                }
            }
            Err(error) => {
                failures += 1;
                warm_ok = false;
                println!("verify warm {:<20} ok=false error={error}", scenario.name);
            }
        }
    }
    runtime.close();
    server.stop();
    println!(
        "verify result bin={} ok={} failures={}",
        bin.display(),
        warm_ok && failures == 0,
        failures
    );
    Ok(if failures > 0 { 1 } else { 0 })
}
