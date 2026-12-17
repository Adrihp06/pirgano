//! Measure just `extract`. The two sides never share a home, process or archive.
use super::{Runner, V, exceeds, host_load, json, paired_ratios, percentiles, wall_time, write};
use crate::{corpus, hash, process::Usage};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const FIXTURES: &[u8] = include_bytes!("../../fixtures/social.json");

#[derive(clap::Args)]
pub struct Args {
    baseline: PathBuf,
    candidate: PathBuf,
    #[arg(long)]
    out: PathBuf,
    /// Full passes over the fixtures on each side. All passes are measured.
    #[arg(long, default_value_t=20, value_parser=clap::value_parser!(u32).range(1..))]
    rounds: u32,
    /// Simultaneous CLI processes within one build. The two builds run separately.
    #[arg(long, default_value_t=1, value_parser=clap::value_parser!(u16).range(1..))]
    jobs: u16,
    /// Optional maximum growth of median successful extraction time, in percent.
    #[arg(long)]
    max_slowdown_pct: Option<u32>,
    /// Maximum median paired slowdown per fixture, including expected rejections.
    #[arg(long)]
    max_fixture_slowdown_pct: Option<u32>,
    /// Include a deterministic HTML discussion with 4096 comments.
    #[arg(long)]
    large: bool,
    /// Fail if diagnostics differ on expected rejections too.
    #[arg(long)]
    strict_stderr: bool,
}

struct Reading {
    index: usize,
    micros: u64,
    digest: String,
    stderr: String,
    usage: Option<Usage>,
}

fn discussion() -> V {
    use std::fmt::Write;
    let path = "/r/travel/comments/abc/example/";
    let mut html = format!(
        r#"<shreddit-post permalink="{path}" author="OP"><div slot="text-body">Details</div></shreddit-post>"#
    );
    for i in 1..=4096 {
        write!(html,r#"<shreddit-comment thingid="t1_{i}" permalink="{path}{i}" author="author{i}"><div slot="comment">Comment {i} on a public discussion. Viaje 旅</div></shreddit-comment>"#).unwrap();
    }
    json!({"name":"reddit-4096","url":format!("https://www.reddit.com{path}"),"html":html})
}

fn response_digest(case: &V, code: i32, doc: V) -> Result<String> {
    Ok(hash(format!("{code}:{}", fingerprint(case, doc)?)))
}

fn fingerprint(case: &V, mut doc: V) -> Result<String> {
    if case["reject"] == true {
        ensure!(
            doc["error"].as_str().is_some_and(|s| !s.trim().is_empty()),
            "empty rejection"
        );
    } else {
        ensure!(
            case["url"].is_string() && doc["source"] == case["url"],
            "wrong source"
        );
        if case["capabilities"] != true {
            corpus::evidence(&doc)?;
        }
    }
    doc.as_object_mut()
        .context("missing document")?
        .remove("captured_at");
    doc.sort_all_objects();
    Ok(hash(serde_json::to_vec(&doc)?))
}

fn extract(bin: &Path, case: &V, index: usize) -> Result<Reading> {
    let runner = Runner {
        bin: bin.to_owned(),
        home: tempfile::tempdir()?,
    };
    let mut command = runner.social_command(case)?;
    command.env("TMPDIR", runner.home.path());
    let start = Instant::now();
    let measured = runner.measured(&mut command, None, 30)?;
    let micros = start.elapsed().as_micros().try_into()?;
    let code = measured
        .output
        .status
        .code()
        .context("extraction terminated by signal")?;
    let stderr = hash(&measured.output.stderr);
    let doc = Runner::parse_json(measured.output, case["reject"] == true)?;
    if case["name"] == "reddit-4096" {
        ensure!(
            doc["comments"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "missing large-page replies"
        );
    }
    Ok(Reading {
        index,
        micros,
        stderr,
        usage: measured.usage,
        digest: response_digest(case, code, doc)?,
    })
}

// Rotate the fixture order between rounds. Use the same queue on both
// builds and put measurements back in fixture order after each block.
fn block(bin: &Path, cases: &[V], jobs: usize, round: usize) -> Result<Vec<Reading>> {
    let cursor = AtomicUsize::new(0);
    let mut all = Vec::with_capacity(cases.len());
    std::thread::scope(|scope| -> Result<()> {
        let mut threads = Vec::new();
        for _ in 0..jobs {
            threads.push(std::thread::Builder::new().spawn_scoped(
                scope,
                || -> Result<Vec<Reading>> {
                    let mut readings = Vec::new();
                    loop {
                        let pos = cursor.fetch_add(1, Ordering::Relaxed);
                        if pos >= cases.len() {
                            break;
                        }
                        let index = (pos + round % cases.len()) % cases.len();
                        readings.push(
                            extract(bin, &cases[index], index)
                                .with_context(|| format!("fixture {index}"))?,
                        );
                    }
                    Ok(readings)
                },
            )?);
        }
        for thread in threads {
            all.extend(
                thread
                    .join()
                    .map_err(|_| anyhow::anyhow!("extraction worker failed"))??,
            );
        }
        Ok(())
    })?;
    all.sort_unstable_by_key(|s| s.index);
    ensure!(
        all.iter().map(|s| s.index).eq(0..cases.len()),
        "incomplete extraction block"
    );
    Ok(all)
}

#[derive(Default)]
struct Times {
    ok: Vec<u64>,
    reject: Vec<u64>,
}

impl Times {
    fn summary(&self) -> V {
        json!({
            "successful":{"n":self.ok.len(), "wall_us":percentiles(self.ok.clone())},
            "expected_rejections":{"n":self.reject.len(),"wall_us":percentiles(self.reject.clone())}
        })
    }
}

#[derive(Default)]
struct Fixture {
    wall: [Vec<u64>; 2],
    cpu: [Vec<u64>; 2],
    rss: [Vec<u64>; 2],
}

impl Fixture {
    fn record(&mut self, side: usize, reading: &Reading) {
        self.wall[side].push(reading.micros);
        if let Some(usage) = reading.usage {
            self.cpu[side].push(usage.cpu_us);
            self.rss[side].push(usage.rss_kib);
        }
    }

    fn summary(&self, limit: Option<u32>) -> V {
        let pairs = self.wall[0]
            .iter()
            .copied()
            .zip(self.wall[1].iter().copied())
            .collect::<Vec<_>>();
        let slower = pairs.iter().filter(|&&(a, b)| exceeds(a, b, limit)).count();
        let mut stats = json!({
            "wall_us":self.wall.each_ref().map(|m| percentiles(m.clone())),
            "paired_candidate_over_baseline":paired_ratios(&pairs),
            "pairs_over_limit":limit.map(|_|slower),
            "over_limit":slower>pairs.len()/2
        });
        if !self.cpu[0].is_empty() {
            stats["cpu_us"] = json!(self.cpu.each_ref().map(|m| percentiles(m.clone())));
            stats["peak_rss_kib"] = json!(self.rss.each_ref().map(|m| percentiles(m.clone())));
        }
        stats
    }
}

pub fn run(args: Args) -> Result<()> {
    ensure!(!args.out.try_exists()?, "output already exists");
    let mut cases: Vec<V> = serde_json::from_slice(FIXTURES)?;
    let fixtures_sha256 = if args.large {
        cases.push(discussion());
        hash(serde_json::to_vec(&cases)?)
    } else {
        hash(FIXTURES)
    };
    let start_load = host_load();
    ensure!(
        cases.iter().any(|c| c["reject"] == true) && cases.iter().any(|c| c["reject"] != true),
        "both outcome groups are required"
    );
    let jobs = usize::from(args.jobs);
    ensure!(
        jobs <= cases.len(),
        "at most {} jobs for this fixture set",
        cases.len()
    );
    let bins = [
        args.baseline.canonicalize()?,
        args.candidate.canonicalize()?,
    ];
    let digest =
        || -> Result<[String; 2]> { Ok([crate::digest(&bins[0])?, crate::digest(&bins[1])?]) };
    let hashes = digest()?;
    let mut by_fixture: Vec<_> = (0..cases.len()).map(|_| Fixture::default()).collect();
    let mut reference = Vec::new();
    let mut reference_stderr = Vec::new();
    let mut stderr_changes = BTreeSet::new();
    let mut times = [Times::default(), Times::default()];
    let mut changes = BTreeSet::new();
    let mut samples = Vec::new();
    let sides = ["baseline", "candidate"];
    for round in 0..args.rounds as usize {
        let first = round % 2;
        for side in [first, 1 - first] {
            let measures = block(&bins[side], &cases, jobs, round)
                .with_context(|| format!("{} pass {}", sides[side], round + 1))?;
            let mut wall = Vec::with_capacity(cases.len());
            let mut cpu = Vec::new();
            let mut rss = Vec::new();
            let mut changed = Vec::new();
            let mut diagnostics = Vec::new();
            for reading in measures {
                let i = reading.index;
                by_fixture[i].record(side, &reading);
                if let Some(usage) = reading.usage {
                    cpu.push(usage.cpu_us);
                    rss.push(usage.rss_kib);
                }
                if round == 0 && side == 0 {
                    reference.push(reading.digest);
                    reference_stderr.push(reading.stderr);
                } else {
                    let stderr_changed = reference_stderr[i] != reading.stderr;
                    if stderr_changed {
                        stderr_changes.insert(i);
                        diagnostics.push(i);
                    }
                    if reference[i] != reading.digest
                        || (stderr_changed && (args.strict_stderr || cases[i]["reject"] != true))
                    {
                        changes.insert(i);
                        changed.push(i);
                    }
                }
                let bucket = &mut times[side];
                if cases[i]["reject"] == true {
                    bucket.reject.push(reading.micros)
                } else {
                    bucket.ok.push(reading.micros)
                }
                wall.push(reading.micros);
            }
            let mut block = json!({"round":round+1,"side":sides[side],"wall_us":wall,
                "changed":changed, "stderr_changed":diagnostics});
            if !cpu.is_empty() {
                block["cpu_us"] = json!(cpu);
                block["peak_rss_kib"] = json!(rss);
            }
            samples.push(block);
        }
    }
    ensure!(digest()? == hashes, "executable changed during benchmark");
    let [a, b] = times.map(|t| t.summary());
    let median = |s: &V| {
        s["successful"]["wall_us"]["p50"]
            .as_u64()
            .context("no successful samples")
    };
    let cost = wall_time(median(&a)?, median(&b)?, args.max_slowdown_pct);
    let fixture_stats = by_fixture
        .iter()
        .map(|f| f.summary(args.max_fixture_slowdown_pct))
        .collect::<Vec<_>>();
    let violations = fixture_stats
        .iter()
        .enumerate()
        .filter_map(|(i, f)| (f["over_limit"] == true).then_some(i))
        .collect::<Vec<_>>();
    let passed = changes.is_empty() && cost["over_limit"] == false && violations.is_empty();
    let names = cases.iter().map(|c| &c["name"]).collect::<Vec<_>>();
    let report = json!({
        "schema":2,"jobs":jobs,"rounds":args.rounds,"fixtures_sha256":fixtures_sha256,
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "available_parallelism":std::thread::available_parallelism().ok().map(|n| n.get()),
        "load_average":[start_load,host_load()], "same_executable":hashes[0]==hashes[1],
        "fixture_stats":fixture_stats, "fixture_violations":violations,
        "max_fixture_slowdown_pct":args.max_fixture_slowdown_pct,
        "strict_stderr":args.strict_stderr,"stderr_changed":stderr_changes, "reference_stderr_sha256":reference_stderr,
        "fixtures":names,"executables_sha256":hashes,"reference_digests":reference,
        "baseline":a,"candidate":b,"success_p50":cost,"samples":samples,
        "changed":changes,"passed":passed
    });
    write(&args.out, &report)?;
    println!(
        "{}",
        json!({"jobs":jobs,"rounds":args.rounds,"passed":passed,
        "samples":samples.len()*cases.len(),"changed":changes,"success_p50":cost,
        "stderr_changed":stderr_changes,"fixture_violations":violations})
    );
    ensure!(
        passed,
        "extraction output drift or time budget exceeded, inspect report"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_one_slow_fixture_when_the_pooled_median_is_unchanged() {
        let a = vec![10; 9];
        let b = vec![10, 10, 30, 10, 10, 30, 10, 10, 30];
        assert_eq!(percentiles(a)["p50"], percentiles(b)["p50"]);
        let f = Fixture {
            wall: [vec![10, 10, 10], vec![30, 30, 30]],
            ..Default::default()
        };
        let result = f.summary(Some(25));
        assert_eq!(result["paired_candidate_over_baseline"]["p50"], 3.0);
        assert_eq!(result["over_limit"], true);
        assert_eq!(f.summary(Some(200))["over_limit"], false);
        assert_eq!(f.summary(None)["over_limit"], false);
        let uneven = Fixture {
            wall: [vec![10, 100, 200], vec![30, 100, 600]],
            ..Default::default()
        };
        assert_eq!(uneven.summary(Some(25))["over_limit"], true);
        assert_eq!(uneven.summary(Some(25))["pairs_over_limit"], 2);
    }

    #[test]
    fn rejection_exit_code_is_part_of_the_digest() {
        let digest = |code| {
            response_digest(&json!({"reject":true}), code, json!({"error":"denied"})).unwrap()
        };
        assert_ne!(digest(1), digest(2));
        let page = discussion();
        assert!(page["html"].as_str().unwrap().len() > 512 * 1024);
        assert_eq!(page, discussion());
    }

    #[test]
    fn only_observation_time_can_vary() {
        let case = json!({"url":"page","capabilities":true});
        let digest = |doc| fingerprint(&case, doc).unwrap();
        let a = digest(json!({"source":"page","captured_at":"today","tracks":[1,2]}));
        assert_eq!(
            a,
            digest(json!({"tracks":[1,2],"captured_at":"yesterday","source":"page"}))
        );
        assert_ne!(a, digest(json!({"tracks":[2,1],"source":"page"})));
        assert!(fingerprint(&case, json!({"source":"other"})).is_err());
        let reject = json!({"reject":true});
        assert!(fingerprint(&reject, json!({"error":" "})).is_err());
        assert_ne!(
            fingerprint(&reject, json!({"error":"denied"})).unwrap(),
            fingerprint(&reject, json!({"error":"unsupported"})).unwrap()
        );
    }
}
