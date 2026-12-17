use canarias_boe::bot::{BotArgs, run_bot_stdout};
use clap::Parser;

fn main() {
    if let Some(code) = canarias_boe::run_child_bot_if_requested() {
        std::process::exit(code);
    }
    let args = BotArgs::parse();
    if let Err(error) = run_bot_stdout(&args) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
