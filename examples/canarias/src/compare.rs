use crate::support::{
    BOE_ORIGIN, OfflineFixtures, Result, logical_url, resolve_program, resolve_recipe,
    run_subprocess, tail_chars,
};
use bench_documents::boe::{BOE_DAY_CASES, BOE_TIMING_CASES};
use clap::Parser;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub const CHILD_BOT_ENV: &str = "CANARIAS_BOE_CHILD_BOT";
const BOT_BIN_ENV: &str = "CANARIAS_BOE_BOT_BIN";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Engine {
    Pirgano,
    Bot,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pirgano => "pirgano",
            Self::Bot => "bot",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReferenceCase {
    pub day: String,
    pub doc_id: String,
    pub scenario_name: String,
    pub expected: [String; 3],
}

pub fn reference_cases() -> Vec<ReferenceCase> {
    BOE_TIMING_CASES
        .iter()
        .zip(BOE_DAY_CASES.iter())
        .map(
            |((day, doc_id, _, expected), (_, _, scenario_name))| ReferenceCase {
                day: (*day).to_string(),
                doc_id: (*doc_id).to_string(),
                scenario_name: (*scenario_name).to_string(),
                expected: expected.map(str::to_string),
            },
        )
        .collect()
}

#[derive(Clone, Debug, Parser)]
#[command(
    name = "compare",
    about = "Native Rust port of examples/canarias/compare.py"
)]
pub struct CompareArgs {
    #[arg(long, default_value = "pirgano")]
    pub bin: PathBuf,
    #[arg(long)]
    pub out: PathBuf,
    #[arg(long, default_value_t = 1, value_parser = parse_rounds)]
    pub rounds: u8,
    #[arg(long, default_value = "pirgano,bot")]
    pub engines: String,
    #[arg(long)]
    pub bot_bin: Option<PathBuf>,
    #[arg(long)]
    pub recipe: Option<PathBuf>,
    #[arg(long)]
    pub fixtures: Option<PathBuf>,
    #[arg(long, default_value_t = 1000)]
    pub delay_ms: u64,
    #[arg(long, default_value_t = 70.0)]
    pub timeout: f64,
}

fn parse_rounds(text: &str) -> std::result::Result<u8, String> {
    let value: u8 = text
        .parse()
        .map_err(|_| format!("invalid rounds value: {text}"))?;
    if (1..=5).contains(&value) {
        Ok(value)
    } else {
        Err("rounds must be between 1 and 5".into())
    }
}

fn parse_engines(text: &str) -> Result<Vec<Engine>> {
    let mut engines = Vec::new();
    for name in text
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let engine = match name {
            "pirgano" => Engine::Pirgano,
            "bot" => Engine::Bot,
            other => {
                return Err(format!(
                    "unknown engine {other:?}; supported engines are pirgano and bot"
                ));
            }
        };
        if !engines.contains(&engine) {
            engines.push(engine);
        }
    }
    if engines.is_empty() {
        return Err("no engines selected".into());
    }
    Ok(engines)
}

enum BotProgram {
    Direct(PathBuf),
    CurrentExe(PathBuf),
}

fn bot_program(explicit: Option<&Path>) -> BotProgram {
    if let Some(path) = explicit {
        return BotProgram::Direct(path.to_path_buf());
    }
    if let Ok(path) = std::env::var(BOT_BIN_ENV) {
        return BotProgram::Direct(PathBuf::from(path));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let name = if cfg!(windows) { "bot.exe" } else { "bot" };
            let sibling = parent.join(name);
            if sibling.is_file() {
                return BotProgram::Direct(sibling);
            }
        }
        return BotProgram::CurrentExe(exe);
    }
    BotProgram::Direct(PathBuf::from("bot"))
}

fn pdf_link(base_url: &str, kind: &str, doc_id: &str) -> String {
    if kind == "pdf" {
        base_url.to_string()
    } else {
        format!("{base_url}pdfs/BOE-B-2026-{doc_id}.pdf")
    }
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[middle])
    } else {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    }
}

fn append_error(error: &mut String, addition: &str) {
    if !error.is_empty() {
        error.push(' ');
    }
    error.push_str(addition);
}

pub fn run_compare(args: &CompareArgs) -> Result<i32> {
    if args.timeout <= 0.0 {
        return Err("timeout must be positive".into());
    }
    let engines = parse_engines(&args.engines)?;
    let recipe = resolve_recipe(args.recipe.as_deref())?;
    let offline = match &args.fixtures {
        Some(path) => Some(OfflineFixtures::open(Some(path.as_path()))?),
        None => None,
    };
    let cases = reference_cases();
    let bot_program = bot_program(args.bot_bin.as_deref());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args.out)
        .map_err(|error| format!("cannot create {}: {error}", args.out.display()))?;
    let mut out_stream = BufWriter::new(file);
    let mut timings: HashMap<Engine, Vec<f64>> =
        engines.iter().map(|engine| (*engine, Vec::new())).collect();
    let timeout = Duration::from_secs_f64(args.timeout);
    for round in 0..usize::from(args.rounds) {
        for (index, case) in cases.iter().enumerate() {
            let (logical, loopback, scenario_kind) = if let Some(offline) = &offline {
                let scenario = offline
                    .fixtures
                    .scenario(&case.scenario_name)
                    .ok_or_else(|| format!("missing scenario {}", case.scenario_name))?;
                if scenario.kind != "pdf" && scenario.kind != "listing" {
                    return Err(format!("unsupported scenario kind {}", scenario.kind));
                }
                (
                    logical_url(&scenario.path),
                    scenario.url(&offline.base),
                    scenario.kind.clone(),
                )
            } else {
                let url = format!("{BOE_ORIGIN}/boe/dias/2026/10/{}/", case.day);
                (url.clone(), url, "listing".to_string())
            };
            let offset = (index + round) % engines.len();
            let rotated: Vec<Engine> = engines[offset..]
                .iter()
                .chain(engines[..offset].iter())
                .copied()
                .collect();
            for engine in rotated {
                let name = engine.name();
                let (program, command_args, cwd, env, extra_env, expected_link) = match engine {
                    Engine::Pirgano => {
                        let (url, link_base, env, cwd, extra) = match &offline {
                            Some(offline) => (
                                loopback.clone(),
                                loopback.as_str(),
                                Some(&offline.env),
                                Some(offline.project_root.as_path()),
                                Vec::new(),
                            ),
                            None => (logical.clone(), logical.as_str(), None, None, Vec::new()),
                        };
                        let mut command_args: Vec<OsString> = Vec::new();
                        if offline.is_some() {
                            command_args.push("-c".into());
                            command_args.push(
                                offline
                                    .as_ref()
                                    .map(|offline| offline.config.display().to_string())
                                    .unwrap_or_default()
                                    .into(),
                            );
                        }
                        command_args.extend([
                            "scrape".into(),
                            url.into(),
                            "--recipe".into(),
                            recipe.display().to_string().into(),
                        ]);
                        let link = pdf_link(link_base, &scenario_kind, &case.doc_id);
                        (
                            resolve_program(&args.bin),
                            command_args,
                            cwd,
                            env,
                            extra,
                            link,
                        )
                    }
                    Engine::Bot => {
                        let mut command_args: Vec<OsString> = vec![
                            logical.clone().into(),
                            "--plain".into(),
                            "--recipe".into(),
                            recipe.display().to_string().into(),
                        ];
                        if let Some(offline) = &offline {
                            command_args.push("--base-url".into());
                            command_args.push(offline.base.clone().into());
                        }
                        let link = pdf_link(&logical, &scenario_kind, &case.doc_id);
                        match &bot_program {
                            BotProgram::Direct(path) => (
                                resolve_program(path),
                                command_args,
                                None,
                                None,
                                Vec::new(),
                                link,
                            ),
                            BotProgram::CurrentExe(path) => (
                                path.clone(),
                                command_args,
                                None,
                                None,
                                vec![(CHILD_BOT_ENV, "1")],
                                link,
                            ),
                        }
                    }
                };
                let output =
                    match run_subprocess(&program, &command_args, cwd, env, &extra_env, timeout) {
                        Ok(output) => output,
                        Err(error) => {
                            let mut result = Map::new();
                            result.insert("engine".into(), Value::String(name.to_string()));
                            result.insert("day".into(), Value::String(case.day.clone()));
                            result.insert("seconds".into(), Value::from(0.0));
                            result.insert("correct".into(), Value::from(0u64));
                            result.insert("ok".into(), Value::Bool(false));
                            result.insert("rows".into(), Value::Array(Vec::new()));
                            result.insert("error".into(), Value::String(tail_chars(&error, 500)));
                            let result = Value::Object(result);
                            writeln!(
                                out_stream,
                                "{}",
                                serde_json::to_string(&result)
                                    .map_err(|error| format!("cannot serialize result: {error}"))?
                            )
                            .map_err(|error| format!("cannot write result: {error}"))?;
                            out_stream
                                .flush()
                                .map_err(|error| format!("cannot flush result: {error}"))?;
                            println!("{name} {} {:.3} 0 false", case.day, 0.0);
                            continue;
                        }
                    };
                let mut error = if output.timed_out {
                    format!("timeout after {:.1}s", args.timeout)
                } else {
                    tail_chars(&String::from_utf8_lossy(&output.stderr), 500)
                };
                let rows: Vec<Value> = if output.timed_out || output.stdout.is_empty() {
                    Vec::new()
                } else {
                    match serde_json::from_slice::<Value>(&output.stdout) {
                        Ok(value) => value
                            .get("rows")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default(),
                        Err(parse_error) => {
                            append_error(&mut error, &format!("bad json: {parse_error}"));
                            Vec::new()
                        }
                    }
                };
                let matched: Vec<&Value> = rows
                    .iter()
                    .filter(|row| {
                        row.get("pdf").and_then(Value::as_str) == Some(expected_link.as_str())
                    })
                    .collect();
                let row = matched.first().copied();
                let correct = FIELDS
                    .iter()
                    .zip(case.expected.iter())
                    .filter(|(field, expected)| {
                        row.and_then(|row| row.get(*field)).and_then(Value::as_str)
                            == Some(expected.as_str())
                    })
                    .count();
                let ok = rows.len() == matched.len()
                    && matched.len() == 1
                    && correct == 3
                    && output.returncode == 0
                    && !output.timed_out;
                if ok {
                    timings.entry(engine).or_default().push(output.seconds);
                }
                let mut result = Map::new();
                result.insert("engine".into(), Value::String(name.to_string()));
                result.insert("day".into(), Value::String(case.day.clone()));
                result.insert("seconds".into(), Value::from(output.seconds));
                result.insert("correct".into(), Value::from(correct as u64));
                result.insert("ok".into(), Value::Bool(ok));
                result.insert("rows".into(), Value::Array(rows));
                result.insert("error".into(), Value::String(error));
                let result = Value::Object(result);
                writeln!(
                    out_stream,
                    "{}",
                    serde_json::to_string(&result)
                        .map_err(|error| format!("cannot serialize result: {error}"))?
                )
                .map_err(|error| format!("cannot write result: {error}"))?;
                out_stream
                    .flush()
                    .map_err(|error| format!("cannot flush result: {error}"))?;
                println!("{name} {} {:.3} {correct} {ok}", case.day, output.seconds);
                if args.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(args.delay_ms));
                }
            }
        }
    }
    out_stream
        .flush()
        .map_err(|error| format!("cannot flush results: {error}"))?;
    let expected_runs = cases.len() * usize::from(args.rounds);
    for engine in &engines {
        let times = timings.get(engine).map(Vec::as_slice).unwrap_or(&[]);
        let median_text = median(times)
            .map(|value| format!("{value}"))
            .unwrap_or_else(|| "None".into());
        println!("{} {} {median_text}", engine.name(), times.len());
    }
    if engines
        .iter()
        .any(|engine| timings.get(engine).map_or(0, Vec::len) != expected_runs)
    {
        eprintln!("Incomplete comparison. Check raw results.");
        return Ok(1);
    }
    Ok(0)
}

const FIELDS: [&str; 3] = ["expediente", "valor_estimado_eur", "plazo"];
