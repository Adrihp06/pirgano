use anyhow::Result;
use clap::{Args, ValueEnum};
use krill_fetch::{CacheStore, Fetcher};
use krill_scrape::{Output, Request};
use std::{collections::BTreeSet, io::Write, path::PathBuf, sync::Arc};

#[derive(Args)]
pub struct Options {
    url: String,
    #[arg(long)]
    recipe: PathBuf,
    #[arg(long)]
    pages: Option<usize>,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long, value_enum, default_value = "json")]
    format: Format,
}
#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Json,
    Jsonl,
    Csv,
}

pub async fn run(cfg: Arc<krill_core::KrillConfig>, args: Options) -> Result<()> {
    let recipe = toml::from_str(&std::fs::read_to_string(args.recipe)?)?;
    let fetcher = Fetcher::new(cfg, CacheStore::open_in_memory()?)?;
    let output = krill_scrape::run(
        &fetcher,
        Request {
            url: args.url,
            recipe,
            pages: args.pages,
            limit: args.limit,
        },
    )
    .await?;
    write_output(std::io::stdout().lock(), &output, args.format)?;
    if output
        .rows
        .iter()
        .any(|r| r.contains_key("_error") || r.contains_key("_missing"))
    {
        anyhow::bail!("partial scrape: see _error or _missing in output")
    }
    Ok(())
}

fn write_output(mut w: impl Write, out: &Output, format: Format) -> Result<()> {
    if !matches!(format, Format::Json) {
        for warning in &out.warnings {
            eprintln!("{warning}");
        }
        if out.truncated {
            eprintln!("output limited by pages or limit");
        }
    }
    match format {
        Format::Json => writeln!(w, "{}", serde_json::to_string(out)?)?,
        Format::Jsonl => {
            for row in &out.rows {
                writeln!(w, "{}", serde_json::to_string(row)?)?;
            }
        }
        Format::Csv => {
            let keys = out
                .rows
                .iter()
                .flat_map(|row| row.keys())
                .collect::<BTreeSet<_>>();
            let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            if !keys.is_empty() {
                writeln!(
                    w,
                    "{}",
                    keys.iter().map(|k| quote(k)).collect::<Vec<_>>().join(",")
                )?;
                for row in &out.rows {
                    writeln!(
                        w,
                        "{}",
                        keys.iter()
                            .map(|k| quote(row.get(*k).map(String::as_str).unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join(",")
                    )?;
                }
            }
        }
    }
    Ok(())
}
