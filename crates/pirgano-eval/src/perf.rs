//! An isolated process per run gives CPU and peak RSS a fresh accounting boundary.
//! Timings are diagnostic unless the caller sets a median wall-time budget.
pub mod extract;

use super::{Runner, V, compare, json, read, write};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub struct Args {
    baseline: PathBuf,
    candidate: PathBuf,
    #[arg(long)]
    out: PathBuf,
    /// Number of measured pairs, in addition to one warm-up pair.
    #[arg(long, default_value_t=10, value_parser=clap::value_parser!(u32).range(1..))]
    rounds: u32,
    #[arg(long)]
    social: bool,
    #[arg(long)]
    contracts: bool,
    #[arg(long)]
    workflows: bool,
    #[command(flatten)]
    limits: Limits,
}

#[derive(clap::Args, Default)]
struct Limits {
    /// Fail when candidate suite p50 exceeds baseline p50 by more than this percent.
    #[arg(long)]
    max_slowdown_pct: Option<u32>,
    /// Also limit median wall time separately for each enabled stage, in percent.
    #[arg(long)]
    max_stage_slowdown_pct: Option<u32>,
    /// Limit executable size growth relative to the baseline, in percent.
    #[arg(long)]
    max_bytes_growth_pct: Option<u32>,
    /// Limit growth of median child CPU time, in percent (Linux).
    #[arg(long)]
    max_cpu_growth_pct: Option<u32>,
    /// Limit growth of the median largest-child peak RSS, in percent (Linux).
    #[arg(long)]
    max_rss_growth_pct: Option<u32>,
}

pub fn record_children(_values: &mut V) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initialises a single rusage structure on success.
        let usage = unsafe {
            if libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            usage.assume_init()
        };
        let micros = |t: libc::timeval| i128::from(t.tv_sec) * 1_000_000 + i128::from(t.tv_usec);
        _values["children_cpu_us"] = json!(micros(usage.ru_utime) + micros(usage.ru_stime));
        _values["largest_child_rss_kib"] = json!(usage.ru_maxrss);
    }
    Ok(())
}

fn once(exe: &Path, bin: &Path, args: &Args) -> Result<V> {
    let runner = Runner {
        bin: exe.to_owned(),
        home: tempfile::tempdir()?,
    };
    let dst = runner.home.path().join("report.json");
    let mut cmd = runner.command();
    cmd.args(["run", "--bin"]).arg(bin).arg("--out").arg(&dst);
    for (enabled, flag) in [
        (args.social, "--social"),
        (args.contracts, "--contracts"),
        (args.workflows, "--workflows"),
    ] {
        if enabled {
            cmd.arg(flag);
        }
    }
    let result = runner.bounded(&mut cmd, None, 300)?;
    ensure!(
        result.status.success(),
        "offline checks failed, run pirgano-eval run directly to diagnose"
    );
    read(&dst)
}

fn percentiles(mut samples: Vec<u64>) -> V {
    samples.sort_unstable();
    let at = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1];
    json!({"p50":at(50),"p95":at(95),"p99":at(99)})
}

fn summary(samples: &[V], side: &str) -> Result<V> {
    let mut groups = BTreeMap::<&str, Vec<u64>>::new();
    for sample in samples {
        for (name, value) in sample[side].as_object().context("missing measurements")? {
            groups
                .entry(name)
                .or_default()
                .push(value.as_u64().context("invalid measurement")?);
        }
    }
    let mut out = json!({});
    for (name, values) in groups {
        ensure!(
            values.len() == samples.len(),
            "inconsistent measurements for {name}"
        );
        out[name] = percentiles(values);
    }
    Ok(out)
}

fn verify(reference: &V, measured: &V) -> Result<()> {
    ensure!(
        reference["binary_sha256"].is_string()
            && reference["binary_sha256"] == measured["binary_sha256"],
        "executable changed during benchmark"
    );
    let diff = compare(reference, measured)?;
    ensure!(
        diff["changed"] == json!({}),
        "inconsistent results across rounds in {:?}",
        diff["changed"].as_object().unwrap().keys()
    );
    Ok(())
}

fn exceeds(baseline: u64, candidate: u64, limit: Option<u32>) -> bool {
    // Compare exactly, including the boundary and a possible zero baseline.
    limit.is_some_and(|pct| {
        u128::from(candidate) * 100 > u128::from(baseline) * (100 + u128::from(pct))
    })
}

fn wall_time(baseline: u64, candidate: u64, limit: Option<u32>) -> V {
    json!({
        "baseline_us":baseline, "candidate_us":candidate,
        "delta_us":i128::from(candidate)-i128::from(baseline),
        "candidate_over_baseline":(baseline != 0).then(|| candidate as f64 / baseline as f64),
        "max_slowdown_pct":limit, "over_limit":exceeds(baseline,candidate,limit)
    })
}

// Pair adjacent runs before taking a median to keep common changes in
// machine load from dominating the estimate. A zero denominator has no
// defined ratio and remains visible as a count.
fn paired_ratios(pairs: &[(u64, u64)]) -> V {
    let mut ratios = pairs
        .iter()
        .filter(|(a, _)| *a != 0)
        .map(|&(a, b)| b as f64 / a as f64)
        .collect::<Vec<_>>();
    ratios.sort_unstable_by(f64::total_cmp);
    let n = ratios.len();
    let at = |pct: usize| (n > 0).then(|| ratios[(n * pct).div_ceil(100) - 1]);
    json!({"n":n,"zero_baselines":pairs.len()-n,"p25":at(25),"p50":at(50),"p75":at(75)})
}

fn host_load() -> Option<[f64; 3]> {
    let data = std::fs::read_to_string("/proc/loadavg").ok()?;
    let mut numbers = data.split_whitespace();
    Some([
        numbers.next()?.parse().ok()?,
        numbers.next()?.parse().ok()?,
        numbers.next()?.parse().ok()?,
    ])
}

fn costs(baseline: &V, candidate: &V, bytes: &V, limits: &Limits) -> Result<V> {
    let medians = |key: &str| -> Result<(u64, u64)> {
        let value = |side: &V| {
            side[key]["p50"]
                .as_u64()
                .with_context(|| format!("missing median {key}"))
        };
        Ok((value(baseline)?, value(candidate)?))
    };
    let (a, b) = medians("suite_us")?;
    let mut violations = Vec::new();
    if exceeds(a, b, limits.max_slowdown_pct) {
        violations.push("suite_us");
    }
    let mut stages = json!({});
    for key in [
        "ranking_us",
        "search_us",
        "contracts_us",
        "workflows_us",
        "social_us",
    ] {
        if key != "ranking_us" && baseline.get(key).is_none() && candidate.get(key).is_none() {
            continue;
        }
        let (old, new) = medians(key)?;
        stages[key] = wall_time(old, new, limits.max_stage_slowdown_pct);
        if exceeds(old, new, limits.max_stage_slowdown_pct) {
            violations.push(key);
        }
    }
    let mut resources = json!({});
    for (key, limit) in [
        ("executable_bytes", limits.max_bytes_growth_pct),
        ("children_cpu_us", limits.max_cpu_growth_pct),
        ("largest_child_rss_kib", limits.max_rss_growth_pct),
    ] {
        let (old, new) = if key == "executable_bytes" {
            (
                bytes[0].as_u64().context("missing baseline size")?,
                bytes[1].as_u64().context("missing candidate size")?,
            )
        } else if limit.is_none() && baseline.get(key).is_none() && candidate.get(key).is_none() {
            continue;
        } else {
            medians(key)?
        };
        let over_limit = exceeds(old, new, limit);
        if over_limit {
            violations.push(key);
        }
        resources[key] =
            json!({"baseline":old,"candidate":new,"max_growth_pct":limit,"over_limit":over_limit});
    }
    Ok(
        json!({"suite_p50":wall_time(a,b,limits.max_slowdown_pct),"stages_p50":stages,"resources":resources,"violations":violations}),
    )
}

pub fn run(args: Args) -> Result<()> {
    ensure!(!args.out.exists(), "output already exists");
    let start_load = host_load();
    ensure!(
        cfg!(target_os = "linux")
            || (args.limits.max_cpu_growth_pct.is_none()
                && args.limits.max_rss_growth_pct.is_none()),
        "CPU and RSS budgets require Linux"
    );
    let bins = [
        args.baseline.canonicalize()?,
        args.candidate.canonicalize()?,
    ];
    let exe = std::env::current_exe()?;
    let names = ["baseline", "candidate"];
    let mut warm = [V::Null, V::Null];
    let mut samples = Vec::new();
    for round in 0..=args.rounds {
        let order = if round.is_multiple_of(2) {
            [0, 1]
        } else {
            [1, 0]
        };
        let mut sample = json!({"round":round,"first":names[order[0]]});
        for side in order {
            let report = once(&exe, &bins[side], &args)
                .with_context(|| format!("{} round {round}", names[side]))?;
            if round == 0 {
                warm[side] = report;
            } else {
                verify(&warm[side], &report)?;
                sample[names[side]] = report["measurements"].clone();
            }
        }
        if round > 0 {
            samples.push(sample);
        }
    }
    let diff = compare(&warm[0], &warm[1])?;
    let baseline = summary(&samples, names[0])?;
    let candidate = summary(&samples, names[1])?;
    let costs = costs(&baseline, &candidate, &diff["bytes"], &args.limits)?;
    let mut paired = json!({});
    for key in baseline.as_object().unwrap().keys() {
        let pairs = samples
            .iter()
            .map(|sample| {
                Ok((
                    sample["baseline"][key]
                        .as_u64()
                        .context("missing baseline metric")?,
                    sample["candidate"][key]
                        .as_u64()
                        .context("missing candidate metric")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        paired[key] = paired_ratios(&pairs);
    }
    let report = json!({
        "schema":1,"rounds":args.rounds,"warmup_pairs":1,
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "available_parallelism":std::thread::available_parallelism().ok().map(|n| n.get()),
        "load_average":[start_load,host_load()], "paired_candidate_over_baseline":paired,
        "same_executable":warm[0]["binary_sha256"]==warm[1]["binary_sha256"],
        "inputs":warm[0]["inputs"],"comparison":diff,
        "baseline":baseline, "candidate":candidate, "samples":samples,
        "suite_p50":costs["suite_p50"], "stages_p50":costs["stages_p50"],
        "resources":costs["resources"], "violations":costs["violations"],
        "passed":diff["changed"] == json!({}) && costs["violations"] == json!([]),
    });
    write(&args.out, &report)?;
    println!(
        "{} measured pairs, suite p50 {} / {} microseconds",
        args.rounds, report["baseline"]["suite_us"]["p50"], report["candidate"]["suite_us"]["p50"]
    );
    ensure!(
        diff["changed"] == json!({}),
        "output drift detected, inspect comparison in report"
    );
    ensure!(
        costs["violations"] == json!([]),
        "requested budgets exceeded for {}",
        costs["violations"]
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_ratios_keep_related_observations_together() {
        let stats = paired_ratios(&[(10, 30), (100, 100), (200, 600), (0, 5)]);
        assert_eq!(stats["p50"], 3.0);
        assert_eq!(stats["zero_baselines"], 1);
        assert!(paired_ratios(&[(0, 0)])["p50"].is_null());
    }

    #[test]
    fn timing_noise_is_separate_from_correctness() {
        let mut row = json!({"schema":1,"inputs":{"id":1},"binary_sha256":"same","cases":{"a":1},"measurements":{"suite_us":1}});
        let baseline = row.clone();
        row["measurements"]["suite_us"] = json!(4);
        verify(&baseline, &row).unwrap();
        row["cases"]["a"] = json!(2);
        assert!(verify(&baseline, &row).is_err());
        row["cases"]["a"] = json!(1);
        row["binary_sha256"] = json!("changed");
        assert!(verify(&baseline, &row).is_err());
    }

    #[test]
    fn nearest_rank_uses_only_complete_measured_rounds() {
        let a = json!({"baseline":{"suite_us":9}});
        let b = json!({"baseline":{"suite_us":4}});
        let c = json!({"baseline":{"suite_us":1}});
        assert_eq!(
            summary(&[a.clone(), b, c], "baseline").unwrap()["suite_us"],
            json!({"p50":4,"p95":9,"p99":9})
        );
        assert!(summary(&[a, json!({"baseline":{}})], "baseline").is_err());
        assert_eq!(percentiles(vec![8, 2, 1, 4])["p50"], 2);
    }

    #[test]
    fn stage_and_resource_checks_can_fail_independently_of_the_suite() {
        let b = json!({"suite_us":{"p50":10_000},"ranking_us":{"p50":8_000},"social_us":{"p50":2_000},
                    "children_cpu_us":{"p50":2000},"largest_child_rss_kib":{"p50":1000}});
        let mut c = b.clone();
        c["suite_us"]["p50"] = json!(12_000);
        c["social_us"]["p50"] = json!(4_000);
        c["largest_child_rss_kib"]["p50"] = json!(1101);
        let sizes = json!([1000, 1051]);
        let limits = Limits {
            max_slowdown_pct: Some(25),
            max_stage_slowdown_pct: Some(10),
            max_bytes_growth_pct: Some(5),
            max_rss_growth_pct: Some(10),
            max_cpu_growth_pct: Some(0),
        };
        let report = costs(&b, &c, &sizes, &limits).unwrap();
        assert_eq!(report["suite_p50"]["over_limit"], false);
        assert_eq!(
            report["violations"],
            json!(["social_us", "executable_bytes", "largest_child_rss_kib"])
        );
        assert_eq!(
            costs(&b, &c, &sizes, &Limits::default()).unwrap()["violations"],
            json!([])
        );
        c.as_object_mut().unwrap().remove("largest_child_rss_kib");
        assert!(costs(&b, &c, &sizes, &limits).is_err());
    }

    #[test]
    fn median_budget_is_optional_inclusive_and_exact() {
        assert_eq!(wall_time(80, 90, Some(12))["over_limit"], true);
        assert_eq!(wall_time(80, 90, Some(13))["over_limit"], false);
        assert_eq!(wall_time(100, 110, Some(10))["over_limit"], false);
        assert_eq!(wall_time(100, 111, Some(10))["over_limit"], true);
        assert_eq!(wall_time(100, 200, None)["over_limit"], false);
        assert_eq!(wall_time(100, 75, Some(0))["delta_us"], -25);
        assert_eq!(wall_time(100, 75, Some(0))["candidate_over_baseline"], 0.75);
        assert_eq!(wall_time(0, 0, Some(0))["over_limit"], false);
        assert_eq!(wall_time(0, 1, Some(1))["over_limit"], true);
        assert!(wall_time(0, 1, None)["candidate_over_baseline"].is_null());
        assert_eq!(
            wall_time(u64::MAX, u64::MAX, Some(u32::MAX))["over_limit"],
            false
        );
        assert_eq!(
            wall_time(u64::MAX - 1, u64::MAX, Some(0))["over_limit"],
            true
        );
    }
}
