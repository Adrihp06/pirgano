use std::path::PathBuf;

use clap::{Parser, Subcommand};

use bench_search::agents::{self, AgentsOptions, FETCH_TOKENS, FETCHES, TOP_K};
use bench_search::discovery::{self, DiscoveryOptions};
use bench_search::places::{self, PlacesQualityOptions, PlacesSpeedOptions};

#[derive(Parser)]
#[command(
    name = "bench-search",
    version,
    about = "Pírgano's agent, place and discovery search benchmarks"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Agent benchmark over MCP stdio
    #[command(alias = "bench-agents")]
    Agents(AgentsArgs),
    /// Replay how much each page read adds to a saved --fixed-fetches run, offline.
    Depth {
        run: PathBuf,
        #[arg(long, default_value = "pirgano")]
        engine: String,
    },
    /// Locate the evidence behind specific query IDs in a saved agent run, offline.
    Inspect {
        run: PathBuf,
        #[arg(required = true)]
        ids: Vec<String>,
        #[arg(long, default_value = "pirgano")]
        engine: String,
        /// Include bounded excerpts of untrusted page text in the JSON output.
        #[arg(long)]
        show_text: bool,
    },
    /// Blindly review excerpts from a fixed sample of two saved runs, without network.
    Review {
        first: PathBuf,
        second: PathBuf,
        #[arg(long, default_value = "pirgano")]
        engine: String,
        /// Sample this many intents, one language per intent. Defaults to all intents.
        #[arg(long)]
        sample_size: Option<usize>,
        #[arg(long, default_value_t = 290)]
        seed: u64,
        /// Print the sampled queries and untrusted excerpts. Keep this output private.
        #[arg(long, conflicts_with = "ratings")]
        show_text: bool,
        /// Score a completed JSON rating sheet. Supply twice to check agreement.
        #[arg(long)]
        ratings: Vec<PathBuf>,
    },
    /// Blindly check the first contextual preview or page from one --inline-pages run.
    InlineReview {
        run: PathBuf,
        #[arg(long, default_value_t = 290)]
        seed: u64,
        /// Include private questions and bounded excerpts. Treat them as untrusted text.
        #[arg(long, conflicts_with = "ratings")]
        show_text: bool,
        /// Supply one or two independently completed rating sheets.
        #[arg(long)]
        ratings: Vec<PathBuf>,
    },
    /// Blindly grade all top-three title/snippet positions of two saved runs, offline.
    Relevance {
        first: PathBuf,
        second: PathBuf,
        #[arg(long, default_value = "pirgano")]
        engine: String,
        #[arg(long, default_value_t = 290)]
        seed: u64,
        /// Include private queries and untrusted result text in the masked packet.
        #[arg(long, conflicts_with = "ratings")]
        show_text: bool,
        /// One sheet for individual results, two for agreement and joint scores.
        #[arg(long)]
        ratings: Vec<PathBuf>,
    },
    /// Place search speed benchmark against `pirgano serve`
    #[command(name = "places-speed", alias = "bench-places-speed")]
    PlacesSpeed(PlacesSpeedArgs),
    /// Place discovery quality benchmark over MCP stdio
    #[command(name = "places-quality", alias = "bench-places-quality")]
    PlacesQuality(PlacesQualityArgs),
    /// Live domain-search check over one MCP process
    Discovery(DiscoveryArgs),
}

#[derive(clap::Args)]
struct AgentsArgs {
    /// Use pirgano alone by default. Add free-search explicitly for an external comparison.
    #[arg(long, default_value = "pirgano")]
    engines: String,
    #[arg(long, default_value_t = default_bin())]
    bin: String,
    #[arg(long, default_value = "uvx free-search-mcp@1.0.1")]
    free_search: String,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    resume: bool,
    #[arg(long)]
    report: Option<PathBuf>,
    #[arg(long)]
    smoke: bool,
    #[arg(long)]
    limit: Option<i64>,
    #[arg(long)]
    multilingual: bool,
    #[arg(long, value_parser = ["en", "es", "it", "pt", "fr", "de"])]
    lang: Option<String>,
    #[arg(long, visible_alias = "interleave-languages")]
    interleave_langs: bool,
    #[arg(long, default_value_t = 1)]
    seed: i64,
    #[arg(long, default_value_t = TOP_K)]
    top_k: i64,
    #[arg(long, default_value_t = FETCHES)]
    fetches: i64,
    /// Ask for 1 to 3 pages inside web_search. No separate web_fetch calls.
    #[arg(long, conflicts_with_all = ["fetches", "fixed_fetches"])]
    inline_pages: Option<usize>,
    /// Attempt the first N distinct pages even after finding a matching snippet or page.
    #[arg(long)]
    fixed_fetches: bool,
    /// Per separate read (default 3000) or shared by inline pages (default 4000).
    #[arg(long)]
    fetch_tokens: Option<i64>,
    #[arg(long, default_value_t = 60.0)]
    timeout: f64,
    /// Seconds between questions (default 2, or 3 for --duckduckgo).
    #[arg(long)]
    pause: Option<f64>,
    #[arg(long)]
    web_engines: bool,
    /// Keep native providers and add DuckDuckGo as the sole HTML engine, one attempt.
    #[arg(long, conflicts_with_all = ["web_engines", "report"])]
    duckduckgo: bool,
    /// Save private Pírgano fusion inputs in OUT/providers for offline replay.
    #[arg(long, conflicts_with = "report")]
    record_providers: bool,
}

#[derive(clap::Args)]
struct PlacesSpeedArgs {
    #[arg(long, default_value = "target/release/pirgano")]
    bin: String,
    #[arg(long)]
    sample: PathBuf,
    #[arg(short = 'n', default_value_t = 150)]
    n: i64,
    #[arg(short = 'c', long = "concurrency", default_value_t = 20)]
    concurrency: i64,
    #[arg(long, default_value_t = 0.0)]
    rate: f64,
    #[arg(long)]
    config: Option<PathBuf>,
    /// Opt in to the HTML engine pool. Defaults to the keyless native providers.
    #[arg(long)]
    web_engines: bool,
    #[arg(long)]
    locality: bool,
    #[arg(long)]
    out: PathBuf,
    #[arg(long)]
    compare: Option<PathBuf>,
    #[arg(long)]
    keep_cache: bool,
}

#[derive(clap::Args)]
struct PlacesQualityArgs {
    #[arg(long)]
    sample: PathBuf,
    #[arg(long)]
    out: PathBuf,
    #[arg(long)]
    report: bool,
    /// Also assess whole names, independent locality mentions and supplied identifiers offline.
    #[arg(long, requires = "report")]
    audit: bool,
    /// Compare against a previous Pírgano quality capture on the same sample and settings.
    #[arg(long, requires_all = ["audit","report"])]
    compare: Option<PathBuf>,
    #[arg(long, value_parser = ["pirgano", "free-search"], default_value = "pirgano")]
    engines: String,
    #[arg(long, default_value = "target/release/pirgano")]
    bin: String,
    #[arg(long)]
    web_engines: bool,
    #[arg(long)]
    batch: bool,
    #[arg(long)]
    typed: bool,
    #[arg(long, default_value = "uvx free-search-mcp@1.0.1")]
    free_search: String,
    #[arg(long, default_value_t = 18.0)]
    timeout: f64,
    #[arg(long, default_value_t = 1.55)]
    interval: f64,
}

#[derive(clap::Args)]
struct DiscoveryArgs {
    #[arg(long, required = true)]
    live: bool,
    /// Pause between independent queries. No retry loop.
    #[arg(long, default_value_t = 3100)]
    pause_ms: u64,
    #[arg(long, default_value_t = default_discovery_bin())]
    bin: String,
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if let Ok(metadata) = candidate.metadata()
            && metadata.is_file()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Some(candidate);
        }
    }
    None
}

fn default_bin() -> String {
    which("pirgano")
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "target/release/pirgano".to_string())
}

fn default_discovery_bin() -> String {
    std::env::var("PIRGANO_BIN").unwrap_or_else(|_| "target/debug/pirgano".to_string())
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Commands::Depth { run, engine } => bench_search::depth(&run, &engine)
            .map(|report| println!("{report}"))
            .map_err(|error| error.to_string()),
        Commands::Relevance {
            first,
            second,
            engine,
            seed,
            show_text,
            ratings,
        } => bench_search::ratings::relevance::review(
            [&first, &second],
            &engine,
            seed,
            show_text,
            &ratings,
        )
        .map(|report| println!("{report}"))
        .map_err(|error| error.to_string()),
        Commands::Review {
            first,
            second,
            engine,
            sample_size,
            seed,
            show_text,
            ratings,
        } => bench_search::ratings::review(
            [&first, &second],
            &engine,
            sample_size,
            seed,
            show_text,
            &ratings,
        )
        .map(|report| println!("{report}"))
        .map_err(|error| error.to_string()),
        Commands::InlineReview {
            run,
            seed,
            show_text,
            ratings,
        } => bench_search::ratings::inline::review(&run, seed, show_text, &ratings)
            .map(|report| println!("{report}"))
            .map_err(|error| error.to_string()),
        Commands::Inspect {
            run,
            ids,
            engine,
            show_text,
        } => bench_search::inspect(&run, &ids, &engine, show_text)
            .map(|report| println!("{report}"))
            .map_err(|error| error.to_string()),
        Commands::Agents(args) => agents::run(&AgentsOptions {
            engines: args.engines,
            bin: args.bin,
            free_search: args.free_search,
            out: args.out,
            resume: args.resume,
            report: args.report,
            smoke: args.smoke,
            limit: args.limit,
            multilingual: args.multilingual,
            lang: args.lang,
            interleave_langs: args.interleave_langs,
            seed: args.seed,
            top_k: args.top_k,
            fetches: if args.inline_pages.is_some() {
                0
            } else {
                args.fetches
            },
            inline_pages: args.inline_pages,
            fixed_fetches: args.fixed_fetches,
            fetch_tokens: args.fetch_tokens.unwrap_or(if args.inline_pages.is_some() {
                4000
            } else {
                FETCH_TOKENS
            }),
            timeout: args.timeout,
            pause: args
                .pause
                .unwrap_or(if args.duckduckgo { 3.0 } else { 2.0 }),
            web_engines: args.web_engines,
            duckduckgo: args.duckduckgo,
            record_providers: args.record_providers,
        }),
        Commands::PlacesSpeed(args) => places::run_speed(&PlacesSpeedOptions {
            bin: args.bin,
            sample: args.sample,
            n: args.n,
            concurrency: args.concurrency,
            rate: args.rate,
            config: args.config,
            web_engines: args.web_engines,
            locality: args.locality,
            out: args.out,
            compare: args.compare,
            keep_cache: args.keep_cache,
        }),
        Commands::PlacesQuality(args) => places::run_quality(&PlacesQualityOptions {
            sample: args.sample,
            out: args.out,
            report: args.report,
            audit: args.audit,
            compare: args.compare,
            engines: args.engines,
            bin: args.bin,
            web_engines: args.web_engines,
            batch: args.batch,
            typed: args.typed,
            free_search: args.free_search,
            timeout: args.timeout,
            interval: args.interval,
        }),
        Commands::Discovery(args) => discovery::run(&DiscoveryOptions {
            live: args.live,
            pause_ms: args.pause_ms,
            bin: args.bin,
        }),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
