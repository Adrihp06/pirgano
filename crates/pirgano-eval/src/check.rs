//! Run the pinned, network-independent release checks in a single invocation.
//! A successful common suite makes no claim about optional social extraction.
use super::{Runner, V, compare, hash, json, run, write};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;

const PIN: &[u8] = include_bytes!("../fixtures/baseline-0.2.3.json");

#[derive(clap::Args)]
pub struct Args {
    /// Executable to launch in a clean environment.
    #[arg(long)]
    bin: PathBuf,
    /// Also require the optional social extension and its extraction scenarios.
    #[arg(long)]
    social: bool,
    /// Also require that the optional extract command is absent.
    #[arg(long, conflicts_with = "social")]
    base_only: bool,
    /// Write a snapshot compatible with compare. The file must not already exist.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Optional upper bound on the candidate executable in bytes.
    #[arg(long)]
    max_bytes: Option<u64>,
}

fn reference(social: bool) -> Result<V> {
    let mut snapshot: V = serde_json::from_slice(PIN)?;
    if !social {
        snapshot["inputs"]
            .as_object_mut()
            .context("missing pinned inputs")?
            .remove("social");
        snapshot["cases"]
            .as_object_mut()
            .context("missing pinned cases")?
            .retain(|id, _| !id.starts_with("social/"));
    }
    Ok(snapshot)
}

fn verdict(report: &V, social: bool, max_bytes: Option<u64>) -> Result<V> {
    let pin = reference(social)?;
    let diff = compare(&pin, report)?;
    let bytes = report["bytes"]
        .as_u64()
        .context("missing executable size")?;
    let size_ok = max_bytes.is_none_or(|limit| bytes <= limit);
    let unchanged = diff["changed"] == json!({});
    Ok(json!({
        "passed":unchanged && size_ok,
        "suite":if social {"common_and_social"} else {"common"},
        "reference_sha256":hash(PIN),
        "reference_version":pin["version"],
        "reference_binary_sha256":pin["binary_sha256"],
        "bytes":bytes, "max_bytes":max_bytes,
        "over_size_limit":!size_ok,
        "comparison":diff
    }))
}

fn extension_present(bin: &std::path::Path) -> Result<bool> {
    let runner = Runner {
        bin: bin.canonicalize()?,
        home: tempfile::tempdir()?,
    };
    let probe = runner.execute(runner.command().args(["extract", "--help"]), None)?;
    match probe.status.code() {
        Some(0) if String::from_utf8_lossy(&probe.stdout).contains(" extract [") => Ok(true),
        Some(2)
            if String::from_utf8_lossy(&probe.stderr)
                .contains("unrecognized subcommand 'extract'") =>
        {
            Ok(false)
        }
        _ => anyhow::bail!("could not determine whether the binary supports extract"),
    }
}

pub(super) fn check(args: Args) -> Result<()> {
    if let Some(path) = &args.out {
        ensure!(!path.try_exists()?, "output already exists");
    }
    let extension = extension_present(&args.bin)?;
    ensure!(
        !args.social || extension,
        "the --social suite requires a binary built with --features social-extract"
    );
    ensure!(
        !args.base_only || !extension,
        "the --base-only check found an unexpected extract command"
    );
    let mut snapshot = run(args.bin, args.social, None, None, None, true, true)
        .with_context(|| if args.social {
            "suite incomplete. The --social suite requires a binary built with --features social-extract"
        } else {
            "common suite incomplete"
        })?;
    snapshot["check"] = match verdict(&snapshot, args.social, args.max_bytes) {
        Ok(verdict) => verdict,
        Err(error) => {
            json!({"passed":false, "error":error.to_string(),"reference_sha256":hash(PIN)})
        }
    };
    snapshot["check"]["extension_present"] = json!(extension);
    if let Some(path) = &args.out {
        write(path, &snapshot)?;
    }
    println!("{}", snapshot["check"]);
    ensure!(
        snapshot["check"]["passed"] == true,
        "check failed, inspect the verdict for incompatible inputs, changed results or a size violation"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshing_the_pin_requires_a_separate_review() {
        let all = reference(true).unwrap();
        assert_eq!(all["version"], "pirgano 0.2.3");
        assert_eq!(
            hash(PIN),
            "b803dce8a0fe9e1768a6c535f06d97ec3daabc98927371e4b4392e15fbc23180"
        );
        let report = verdict(&all, true, None).unwrap();
        assert_eq!(report["reference_version"], all["version"]);
        assert_eq!(report["reference_binary_sha256"], all["binary_sha256"]);
    }

    #[test]
    fn common_suite_is_exactly_the_non_social_partition() {
        let common = reference(false).unwrap();
        let all = reference(true).unwrap();
        assert_eq!(common["cases"].as_object().unwrap().len(), 54);
        assert_eq!(all["cases"].as_object().unwrap().len(), 71);
        assert!(common["inputs"].get("social").is_none());
        for (id, case) in all["cases"].as_object().unwrap() {
            if id.starts_with("social/") {
                assert!(common["cases"].get(id).is_none());
            } else {
                assert_eq!(common["cases"].get(id), Some(case));
            }
        }
        assert!(verdict(&common, true, None).is_err());
        assert_eq!(verdict(&common, false, None).unwrap()["passed"], true);
        assert_eq!(verdict(&all, true, None).unwrap()["passed"], true);
    }

    #[test]
    fn drift_and_optional_size_limit_are_independent() {
        let mut candidate = reference(true).unwrap();
        candidate["bytes"] = json!(123);
        assert_eq!(
            verdict(&candidate, true, Some(123)).unwrap()["passed"],
            true
        );
        let size = verdict(&candidate, true, Some(122)).unwrap();
        assert_eq!(size["over_size_limit"], true);
        assert_eq!(size["passed"], false);
        assert_eq!(size["comparison"]["changed"], json!({}));
        let cases = candidate["cases"].as_object_mut().unwrap();
        cases.remove("mcp/full").unwrap();
        cases.insert("search/unexpected".to_owned(), json!({}));
        cases.get_mut("ranking/0").unwrap()["count"] = json!(500);
        let result = verdict(&candidate, true, None).unwrap();
        assert_eq!(result["passed"], false);
        let families = &result["comparison"]["families"];
        assert_eq!(families["mcp"]["missing"], 1);
        assert_eq!(families["ranking"]["changed"], 1);
        assert_eq!(families["ranking"]["unchanged"], 29);
        assert_eq!(families["search"]["added"], 1);
        assert_eq!(families["social"]["unchanged"], 17);
    }
}
