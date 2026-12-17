use canarias_boe::quality::{QualityArgs, run_quality_stdout};
use clap::Parser;

fn main() {
    if let Some(code) = canarias_boe::run_child_bot_if_requested() {
        std::process::exit(code);
    }
    let args = QualityArgs::parse();
    if let Err(error) = run_quality_stdout(&args) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
