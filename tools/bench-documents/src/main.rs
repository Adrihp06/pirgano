use bench_documents::bench::{self, RunOptions, VerifyOptions};
use bench_documents::boe::{
    BoeCheckOptions, BoeQualityOptions, BoeTimingOptions, run_check, run_quality, run_timing,
};
use bench_documents::fixtures::{describe, import_report, load_fixtures, resolve_recipe_path};
use bench_documents::util::Result;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "bench-documents",
    version,
    about = "Offline native Rust Pírgano document benchmark"
)]
struct Cli {
    #[arg(long, global = true)]
    project_root: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Verify or import the frozen BOE fixture dataset")]
    Fixtures {
        #[command(subcommand)]
        action: FixturesAction,
    },
    #[command(about = "Run the offline Pírgano cold, warm and quality benchmark")]
    Run(RunArgs),
    #[command(about = "Verify all seven fixture scenarios cold and warm via loopback")]
    Verify(VerifyArgs),
    #[command(about = "Measure offline BOE five-word coverage on days 19, 21 and 30")]
    BoeQuality(BoeQualityArgs),
    #[command(about = "Time the fresh Pírgano CLI on BOE days 19, 21 and 30")]
    BoeTiming(BoeTimingArgs),
    #[command(about = "Check both fast_pdf readers with provenance on all seven scenarios")]
    BoeCheck(BoeCheckArgs),
}

#[derive(Subcommand)]
enum FixturesAction {
    #[command(about = "Verify hashes, recipe, reference fields and listing titles")]
    Check {
        #[arg(long)]
        fixtures: Option<PathBuf>,
        #[arg(long)]
        recipe: Option<PathBuf>,
    },
    #[command(about = "Import a BOE report directory into a fixture directory")]
    Import {
        #[arg(long)]
        report: PathBuf,
        #[arg(long)]
        fixtures: Option<PathBuf>,
        #[arg(long)]
        recipe: Option<PathBuf>,
    },
}

#[derive(Args)]
struct RunArgs {
    #[arg(long)]
    bin: Option<PathBuf>,
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long)]
    recipe: Option<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    force: bool,
    #[arg(long)]
    engines: Option<String>,
    #[arg(long, default_value_t = 3)]
    cold_rounds: i64,
    #[arg(long, default_value_t = 5)]
    warm_rounds: i64,
    #[arg(long, default_value_t = 1)]
    warmup: i64,
    #[arg(long, default_value_t = 0)]
    seed: i64,
    #[arg(long, default_value_t = 60.0)]
    timeout: f64,
    #[arg(long, default_value_t = 120.0)]
    cold_timeout: f64,
    #[arg(long)]
    skip_cold: bool,
    #[arg(long)]
    skip_warm: bool,
    #[arg(long)]
    skip_quality: bool,
    #[arg(long)]
    no_results: bool,
}

#[derive(Args)]
struct VerifyArgs {
    #[arg(long)]
    bin: Option<PathBuf>,
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long)]
    recipe: Option<PathBuf>,
    #[arg(long, default_value_t = 60.0)]
    timeout: f64,
    #[arg(long, default_value_t = 120.0)]
    cold_timeout: f64,
}

#[derive(Args)]
struct BoeQualityArgs {
    #[arg(long)]
    bin: Option<PathBuf>,
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long)]
    recipe: Option<PathBuf>,
    #[arg(long, default_value_t = 120.0)]
    timeout: f64,
}

#[derive(Args)]
struct BoeTimingArgs {
    #[arg(long)]
    bin: Option<PathBuf>,
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long)]
    recipe: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    rounds: i64,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long, default_value_t = 70.0)]
    timeout: f64,
    #[arg(long, default_value_t = 0)]
    delay_ms: u64,
}

#[derive(Args)]
struct BoeCheckArgs {
    #[arg(long)]
    bin: Option<PathBuf>,
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long)]
    recipe: Option<PathBuf>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

fn dispatch(cli: Cli) -> Result<i32> {
    let root = cli.project_root;
    match cli.command {
        Command::Fixtures { action } => match action {
            FixturesAction::Check { fixtures, recipe } => {
                let project_root = bench::resolve_project_root(root.as_deref());
                let fixtures_dir = bench::resolve_fixtures(&project_root, fixtures.as_deref());
                let recipe_path = resolve_recipe_path(project_root.as_path(), recipe.as_deref());
                let loaded =
                    load_fixtures(&fixtures_dir, &project_root, recipe_path.as_deref(), true)?;
                bench_documents::fixtures::verify_reference(&loaded)?;
                println!("{}", describe(&loaded));
                Ok(0)
            }
            FixturesAction::Import {
                report,
                fixtures,
                recipe,
            } => {
                let project_root = bench::resolve_project_root(root.as_deref());
                let fixtures_dir = bench::resolve_fixtures(&project_root, fixtures.as_deref());
                let recipe_path = resolve_recipe_path(project_root.as_path(), recipe.as_deref());
                let (docs, listings) = import_report(
                    &report,
                    &fixtures_dir,
                    &project_root,
                    recipe_path.as_deref(),
                )?;
                println!(
                    "imported {docs} documents and {listings} listings into {}",
                    fixtures_dir.display()
                );
                Ok(0)
            }
        },
        Command::Run(args) => bench::run(RunOptions {
            bin: args.bin,
            fixtures: args.fixtures,
            recipe: args.recipe,
            project_root: root,
            out: args.out,
            force: args.force,
            engines: args.engines,
            cold_rounds: args.cold_rounds,
            warm_rounds: args.warm_rounds,
            warmup: args.warmup,
            seed: args.seed,
            timeout: args.timeout,
            cold_timeout: args.cold_timeout,
            skip_cold: args.skip_cold,
            skip_warm: args.skip_warm,
            skip_quality: args.skip_quality,
            no_results: args.no_results,
        }),
        Command::Verify(args) => bench::verify(VerifyOptions {
            bin: args.bin,
            fixtures: args.fixtures,
            recipe: args.recipe,
            project_root: root,
            timeout: args.timeout,
            cold_timeout: args.cold_timeout,
        }),
        Command::BoeQuality(args) => run_quality(BoeQualityOptions {
            bin: args.bin,
            fixtures: args.fixtures,
            recipe: args.recipe,
            project_root: root,
            timeout: args.timeout,
        }),
        Command::BoeTiming(args) => run_timing(BoeTimingOptions {
            bin: args.bin,
            fixtures: args.fixtures,
            recipe: args.recipe,
            project_root: root,
            rounds: args.rounds,
            out: args.out,
            timeout: args.timeout,
            delay_ms: args.delay_ms,
        }),
        Command::BoeCheck(args) => run_check(BoeCheckOptions {
            bin: args.bin,
            fixtures: args.fixtures,
            recipe: args.recipe,
            project_root: root,
            timeout: args.timeout,
        }),
    }
}

fn main() {
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
    }
}
