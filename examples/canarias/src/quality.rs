use crate::bot::{Recipe, Session};
use crate::support::{
    BOE_ORIGIN, OfflineFixtures, Result, resolve_program, resolve_recipe, run_subprocess,
    tail_chars,
};
use bench_documents::boe::BOE_DAY_CASES;
use bench_documents::scoring::{grams, overlap, total_grams};
use clap::Parser;
use scraper::{Html, Selector};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, Parser)]
#[command(
    name = "quality",
    about = "Native Rust port of examples/canarias/quality.py"
)]
pub struct QualityArgs {
    #[arg(long, default_value = "pirgano")]
    pub bin: PathBuf,
    #[arg(long)]
    pub recipe: Option<PathBuf>,
    #[arg(long)]
    pub fixtures: Option<PathBuf>,
    #[arg(long, default_value_t = 120.0)]
    pub timeout: f64,
}

fn write_quality_recipe(dir: &std::path::Path, recipe: &std::path::Path) -> Result<PathBuf> {
    let text = fs::read_to_string(recipe)
        .map_err(|error| format!("cannot read recipe {}: {error}", recipe.display()))?;
    let path = dir.join("quality.toml");
    fs::write(&path, format!("text_chars=20000\n{text}"))
        .map_err(|error| format!("cannot write quality recipe: {error}"))?;
    Ok(path)
}

fn parse_chars(row: &Map<String, Value>, day: &str) -> Result<u64> {
    match row.get("_pdf_chars") {
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| format!("missing or invalid _pdf_chars for day {day}")),
        Some(Value::String(text)) => text
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("missing or invalid _pdf_chars for day {day}")),
        _ => Err(format!("missing or invalid _pdf_chars for day {day}")),
    }
}

pub fn body_text_from_html(html: &str) -> Result<String> {
    let document = Html::parse_document(html);
    let selector =
        Selector::parse("#textoxslt").map_err(|error| format!("invalid selector: {error:?}"))?;
    let Some(element) = document.select(&selector).next() else {
        return Ok(String::new());
    };
    let text = element
        .text()
        .map(str::trim)
        .filter(|chunk| !chunk.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(text)
}

fn scrape_row(
    args: &QualityArgs,
    day: &str,
    recipe: &std::path::Path,
    url: &str,
    offline: Option<&OfflineFixtures>,
    timeout: Duration,
) -> Result<Map<String, Value>> {
    let mut command_args: Vec<OsString> = Vec::new();
    let (cwd, env) = match offline {
        Some(offline) => {
            command_args.push("-c".into());
            command_args.push(offline.config.display().to_string().into());
            (Some(offline.project_root.as_path()), Some(&offline.env))
        }
        None => (None, None),
    };
    command_args.extend([
        "scrape".into(),
        url.into(),
        "--recipe".into(),
        recipe.display().to_string().into(),
    ]);
    let program = resolve_program(&args.bin);
    let output = run_subprocess(&program, &command_args, cwd, env, &[], timeout)?;
    if output.timed_out {
        return Err(format!("timeout after {:.1}s for day {day}", args.timeout));
    }
    if output.returncode != 0 {
        return Err(format!(
            "scrape failed for day {day}: {}",
            tail_chars(&String::from_utf8_lossy(&output.stderr), 500)
        ));
    }
    let parsed: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("bad json for day {day}: {error}"))?;
    let rows = parsed
        .get("rows")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing rows for day {day}"))?;
    if rows.len() != 1 {
        return Err(format!("expected one row for day {day}"));
    }
    let row = rows[0]
        .as_object()
        .ok_or_else(|| format!("row is not an object for day {day}"))?;
    Ok(row.clone())
}

pub fn run_quality(args: &QualityArgs) -> Result<Vec<Value>> {
    if args.timeout <= 0.0 {
        return Err("timeout must be positive".into());
    }
    let recipe = resolve_recipe(args.recipe.as_deref())?;
    let _recipe_check = Recipe::load(&recipe)?;
    let temp = tempfile::Builder::new()
        .prefix("canarias-quality-")
        .tempdir()
        .map_err(|error| format!("cannot create temporary directory: {error}"))?;
    let quality_recipe = write_quality_recipe(temp.path(), &recipe)?;
    let offline = match &args.fixtures {
        Some(path) => Some(OfflineFixtures::open(Some(path.as_path()))?),
        None => None,
    };
    let session = match offline {
        Some(_) => None,
        None => {
            let mut session = Session::new(None);
            session
                .fetch_robots()
                .map_err(|error| format!("robots unavailable: {error}"))?;
            Some(session)
        }
    };
    let timeout = Duration::from_secs_f64(args.timeout);
    let mut lines = Vec::new();
    for (day, doc_id, scenario_name) in BOE_DAY_CASES {
        let (url, reference_text) = match &offline {
            Some(offline) => {
                let scenario = offline
                    .fixtures
                    .scenario(scenario_name)
                    .ok_or_else(|| format!("missing scenario {scenario_name}"))?;
                let doc = offline
                    .fixtures
                    .doc(doc_id)
                    .ok_or_else(|| format!("missing document {doc_id}"))?;
                (scenario.url(&offline.base), doc.body_text.clone())
            }
            None => (
                format!("{BOE_ORIGIN}/boe/dias/2026/10/{day}/"),
                String::new(),
            ),
        };
        let row = scrape_row(args, day, &quality_recipe, &url, offline.as_ref(), timeout)?;
        let text = row
            .get("_pdf_text")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing _pdf_text for day {day}"))?;
        let chars = parse_chars(&row, day)?;
        if chars > text.chars().count() as u64 {
            return Err("Text truncated".into());
        }
        let reference_body = match &offline {
            Some(_) => reference_text,
            None => {
                let html_url = row
                    .get("html")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("missing html URL for day {day}"))?;
                let session = session
                    .as_ref()
                    .ok_or_else(|| "session was not initialized".to_string())?;
                let html = session.get(html_url)?;
                body_text_from_html(&String::from_utf8_lossy(&html))?
            }
        };
        let reference = grams(&reference_body);
        let reference_total = total_grams(&reference);
        if reference_total == 0 {
            return Err("Missing HTML body".into());
        }
        let candidate = grams(text);
        let pirgano = overlap(&reference, &candidate);
        let mut out = Map::new();
        out.insert("day".into(), Value::String(day.to_string()));
        out.insert("reference".into(), Value::from(reference_total as u64));
        out.insert("pirgano".into(), Value::from(pirgano as u64));
        out.insert("pypdf".into(), Value::Null);
        lines.push(Value::Object(out));
    }
    Ok(lines)
}

pub fn run_quality_stdout(args: &QualityArgs) -> Result<()> {
    for line in run_quality(args)? {
        println!(
            "{}",
            serde_json::to_string(&line)
                .map_err(|error| format!("json serialization failed: {error}"))?
        );
    }
    Ok(())
}
