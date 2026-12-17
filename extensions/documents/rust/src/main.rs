mod allocation;
mod cli;
mod control;
mod error;
mod feed;
mod input;
mod ocr;
mod office;
mod util;
mod xml;
mod zip;

use crate::cli::{Command, MIB, Options, ParseAction};
use crate::control::{apply_limit, begin_run, check_signal, install_signal_handlers};
use crate::error::{Failure, Result};
use crate::util::{Budget, clip};
use serde_json::{Map, Value};
use std::io::Write;

fn emit(value: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

fn emit_failure(failure: &Failure) {
    let mut error = Map::new();
    error.insert("code".into(), Value::String(failure.code.clone()));
    error.insert("message".into(), Value::String(failure.message.clone()));
    let mut payload = Map::new();
    payload.insert("ok".into(), Value::Bool(false));
    payload.insert("schema".into(), Value::from(1));
    payload.insert("error".into(), Value::Object(error));
    let _ = emit(&Value::Object(payload));
}

fn run_command(command: Command, opts: Options) -> Result<(String, Value, Vec<String>, bool)> {
    begin_run(opts.timeout);
    apply_limit(libc::RLIMIT_AS, opts.max_memory_mib * MIB)
        .map_err(|err| Failure::tool_failed_code("internal_error", format!("setrlimit: {err}")))?;
    // RLIMIT_AS stops future growth. It cannot revoke mappings already
    // present at startup. Reject an over-budget reader before opening input.
    if !matches!(command, Command::Doctor)
        && let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(kib) = status
            .lines()
            .find_map(|line| line.strip_prefix("VmSize:"))
            .and_then(|line| line.split_whitespace().next()?.parse::<u64>().ok())
        && kib > opts.max_memory_mib * 1024
    {
        return Err(Failure::limit("memory or recursion limit reached"));
    }
    check_signal()?;
    match &command {
        Command::Office { file } => office::command_office(file, &opts),
        Command::ZipList { file } => {
            let bytes = input::read_whole(file, &opts)?;
            let archive = zip::Archive::new(&bytes, &opts)?;
            let (data, warnings) = zip::zip_list(&archive);
            Ok(("zip".to_string(), data, warnings, false))
        }
        Command::ZipRead { file, member } => {
            let bytes = input::read_whole(file, &opts)?;
            let mut archive = zip::Archive::new(&bytes, &opts)?;
            let (data, truncated) = zip::zip_read(&mut archive, member, opts.max_chars)?;
            Ok(("zip".to_string(), data, Vec::new(), truncated))
        }
        Command::Feed { file } => feed::command_feed(file, &opts),
        Command::Ocr { file } => ocr::command_ocr(file, &opts),
        Command::Doctor => ocr::command_doctor(),
    }
}

fn run_with_args(args: &[String]) -> i32 {
    let parsed = match cli::parse_args(args) {
        Ok(action) => action,
        Err(failure) => {
            emit_failure(&failure);
            return failure.exit_code;
        }
    };
    let (command, opts) = match parsed {
        ParseAction::Help(text) => {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(text.as_bytes());
            let _ = stdout.flush();
            return 0;
        }
        ParseAction::Run(command, opts) => (command, opts),
    };
    let command_name = command.name();
    let is_zip_read = command.is_zip_read();
    let max_chars = opts.max_chars;
    let result =
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_command(command, opts)))
        {
            Ok(result) => result,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic".to_string());
                Err(Failure::tool_failed_code(
                    "internal_error",
                    format!("RuntimeError: {message}"),
                ))
            }
        };
    match result {
        Ok((kind, mut data, warnings, truncated)) => {
            let mut budget = Budget {
                remaining: max_chars as i64,
                truncated: false,
            };
            if !is_zip_read {
                data = clip(data, &mut budget);
            }
            let mut payload = Map::new();
            payload.insert("ok".into(), Value::Bool(true));
            payload.insert("schema".into(), Value::from(1));
            payload.insert("command".into(), Value::String(command_name.to_string()));
            payload.insert("format".into(), Value::String(kind));
            payload.insert(
                "truncated".into(),
                Value::Bool(truncated || budget.truncated),
            );
            payload.insert(
                "warnings".into(),
                Value::Array(warnings.into_iter().map(Value::String).collect()),
            );
            payload.insert("data".into(), data);
            match emit(&Value::Object(payload)) {
                Ok(()) => 0,
                Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => 1,
                Err(_) => 1,
            }
        }
        Err(failure) => {
            emit_failure(&failure);
            failure.exit_code
        }
    }
}

fn main() {
    install_signal_handlers();
    std::panic::set_hook(Box::new(|_| {}));
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    let code = run_with_args(&args);
    std::process::exit(code);
}
