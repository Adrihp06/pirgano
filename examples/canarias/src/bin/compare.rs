use canarias_boe::compare::{CompareArgs, run_compare};
use clap::Parser;

fn main() {
    if let Some(code) = canarias_boe::run_child_bot_if_requested() {
        std::process::exit(code);
    }
    let args = CompareArgs::parse();
    match run_compare(&args) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    }
}
