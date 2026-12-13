use anyhow::Result;
use clap::{Args, ValueEnum};
use pirgano_fetch::{CacheStore, Fetcher};
use pirgano_scrape::{Output, Request};
use std::{collections::BTreeSet, io::Write, path::PathBuf, sync::Arc};

#[derive(Args)]
pub struct Options {
    url: String,
    /// Path to a TOML file with item and [fields]. Use --auto to discover a listing first.
    #[arg(long, required_unless_present = "auto", conflicts_with = "auto")]
    recipe: Option<PathBuf>,
    /// Discover tables, repeated rows, document links and JSON-LD. JSON only.
    #[arg(long)]
    pub auto: bool,
    /// Listing pages (1..=20, default 1).
    #[arg(long)]
    pages: Option<usize>,
    /// Record limit (1..=200, default 25).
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

pub async fn run(cfg: Arc<pirgano_core::PirganoConfig>, args: Options) -> Result<()> {
    let fetcher = Fetcher::new(cfg, CacheStore::open_in_memory()?)?;
    if args.auto {
        anyhow::ensure!(
            matches!(args.format, Format::Json),
            "--auto supports JSON output only"
        );
        let value = pirgano_scrape::auto::run(
            &fetcher,
            &args.url,
            args.pages.unwrap_or(1),
            args.limit.unwrap_or(25),
        )
        .await?;
        writeln!(std::io::stdout().lock(), "{value}")?;
        return Ok(());
    }
    let recipe = toml::from_str(&std::fs::read_to_string(
        args.recipe
            .ok_or_else(|| anyhow::anyhow!("missing recipe"))?,
    )?)?;
    let output = pirgano_scrape::run(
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

#[derive(Args)]
pub struct Watch {
    url: String,
    /// Path to a TOML recipe. The first complete poll establishes the baseline.
    #[arg(long)]
    recipe: PathBuf,
    /// Stable row identity. Defaults to the PDF field.
    #[arg(long)]
    key: Option<String>,
    /// Listing pages (1..=20, default 1).
    #[arg(long)]
    pages: Option<usize>,
    /// Record limit (1..=200, default 25).
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long)]
    changes_only: bool,
    /// Repeat at this interval in seconds. Omit for a single poll.
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..=86400))]
    interval: Option<u64>,
}

pub async fn watch(cfg: Arc<pirgano_core::PirganoConfig>, args: Watch) -> Result<()> {
    let dir = cfg.resolved_cache_dir();
    let fetcher = Fetcher::new(cfg, CacheStore::open_in_memory()?)?;
    let recipe = std::fs::read_to_string(args.recipe)?;
    loop {
        let request = Request {
            url: args.url.clone(),
            recipe: toml::from_str(&recipe)?,
            pages: args.pages,
            limit: args.limit,
        };
        let result = pirgano_scrape::watch::poll(
            &fetcher,
            &dir,
            request,
            args.key.as_deref(),
            args.changes_only,
        )
        .await;
        match result {
            Ok(value) => writeln!(std::io::stdout().lock(), "{value}")?,
            Err(e) if args.interval.is_some() => eprintln!("watch failed: {e:#}"),
            Err(e) => return Err(e),
        }
        let Some(secs) = args.interval else {
            return Ok(());
        };
        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
    }
}
