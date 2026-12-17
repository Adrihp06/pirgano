//! Black-box differential evaluation. A snapshot contains digests, never the source documents.
mod check;
mod contracts;
mod corpus;
mod fixtures;
mod keyless;
mod media;
mod ocr_controls;
mod perf;
mod process;
mod recognition;
mod search;
#[path = "../../pirgano-providers/tests/fixtures/ranking/thresholds.rs"]
mod thresholds;
mod tiktok;
mod workflows;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Run the common or social suite and compare with the bundled release reference.
    Check(check::Args),
    /// Alternate two builds on identical offline suites. Check outputs on every repetition.
    Bench(perf::Args),
    /// Time individual social extractions, with a fresh process and archive for every item.
    BenchExtract(perf::extract::Args),
    /// Verify the packaged social CLI, TikTok evidence, and local archive without network access.
    Tiktok(tiktok::Args),
    /// Score local voice and OCR outputs against a labelled corpus without loading any models.
    Recognition(recognition::Args),
    /// Render labelled OCR controls with FFmpeg and run one or two local OCR workers.
    OcrControls(ocr_controls::Args),
    /// Pair two complete bench-search agent runs with optional HTML engines disabled.
    Keyless {
        /// Compare captures made on different dates, retaining the mismatch count.
        #[arg(long)]
        allow_date_drift: bool,
        /// Explicitly allow old captures that did not record keyless or retry settings.
        #[arg(long)]
        allow_legacy: bool,
        /// A separate second run of the baseline executable, with identical settings.
        #[arg(long, requires = "repeat_candidate", conflicts_with = "allow_legacy")]
        repeat_baseline: Option<PathBuf>,
        /// A separate second run of the candidate executable, with identical settings.
        #[arg(long, requires = "repeat_baseline", conflicts_with = "allow_legacy")]
        repeat_candidate: Option<PathBuf>,
        baseline: PathBuf,
        candidate: PathBuf,
    },
    /// Prepare a local replay dataset. Review all records for sensitive data before sharing.
    Fixtures {
        records: PathBuf,
        grades: PathBuf,
        out: PathBuf,
        #[arg(long, default_value_t = 24)]
        queries: usize,
    },
    /// Inspect MCP context size. Explicit tool calls may use the network.
    McpSmoke {
        #[arg(long)]
        bin: PathBuf,
        #[arg(long)]
        full: bool,
        /// Alternating tool names and JSON argument objects.
        calls: Vec<String>,
    },
    /// Evaluate a release executable with isolated state and frozen inputs.
    Run {
        #[arg(long)]
        bin: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Include the social extension and optional TikTok snapshots.
        #[arg(long)]
        social: bool,
        /// Validate MCP schemas, profile boundaries and rejected requests.
        #[arg(long)]
        contracts: bool,
        /// Check typed replay results plus local research, mapping, scraping and watch.
        #[arg(long)]
        workflows: bool,
        #[arg(long, requires = "social")]
        corpus: Option<PathBuf>,
        #[arg(long, requires = "corpus")]
        labels: Option<PathBuf>,
        /// Optional local test clip to compare file, binary stdin and auto input.
        #[arg(long, requires_all=["social","seconds"])]
        media: Option<PathBuf>,
        #[arg(long, requires = "media")]
        seconds: Option<u16>,
    },
    /// Compare matched case IDs. Exit nonzero on any output drift or missing case.
    Compare {
        baseline: PathBuf,
        candidate: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}
// Stream large files so that forked processes do not inherit an artificial
// memory peak from reading the executable into a single buffer.
fn digest(file: &Path) -> Result<String> {
    ensure!(file.is_file(), "expected a local file");
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(file)?, &mut sha)?;
    Ok(hex::encode(sha.finalize()))
}

fn read(path: &Path) -> Result<V> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write(path: &Path, v: &V) -> Result<()> {
    let dst = fs::File::create_new(path)
        .with_context(|| format!("create new report {}", path.display()))?;
    Ok(serde_json::to_writer_pretty(dst, v)?)
}
struct Runner {
    bin: PathBuf,
    home: tempfile::TempDir,
}
impl Runner {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("PIRGANO_KEYLESS", "1")
            .env("LC_ALL", "C.UTF-8")
            .current_dir(self.home.path());
        #[cfg(windows)]
        {
            // A cleared environment can send temporary files to the Windows
            // directory. Give the worker its own writable location.
            for name in ["USERPROFILE", "TEMP", "TMP", "APPDATA", "LOCALAPPDATA"] {
                cmd.env(name, self.home.path());
            }
            if let Some(root) = std::env::var_os("SystemRoot") {
                cmd.env("SystemRoot", root);
            }
        }
        cmd
    }
    fn call(&self, args: &[&str], reject: bool) -> Result<V> {
        self.expect_json(self.command().args(args), reject, None)
    }
    fn expect_json(&self, command: &mut Command, reject: bool, input: Option<&V>) -> Result<V> {
        Self::parse_json(self.execute(command, input)?, reject)
    }
    fn parse_json(output: std::process::Output, reject: bool) -> Result<V> {
        let std::process::Output { status, stdout, .. } = output;
        let v: V = serde_json::from_slice(&stdout).context("expected JSON from executable")?;
        ensure!(
            status.code().is_some()
                && status.success() != reject
                && v.get("error").is_some() == reject,
            "unexpected status or response shape"
        );
        Ok(v)
    }
    fn replay(&self, cases: &[V], details: bool) -> Result<Vec<V>> {
        ensure!(!cases.is_empty(), "no ranking cases");
        let name = if details { "search" } else { "inputs" };
        let dir = self.home.path().join(name);
        fs::create_dir(&dir)?;
        for (i, c) in cases.iter().enumerate() {
            fs::write(
                dir.join(format!("{i:05}.json")),
                serde_json::to_vec(&c["record"])?,
            )?;
        }
        let mut args = vec!["replay", name];
        if details {
            args.push("--details");
        }
        let mut ranked = self.call(&args, false)?;
        ranked.sort_all_objects();
        let V::Array(rows) = ranked else {
            anyhow::bail!("missing ranking outputs")
        };
        ensure!(rows.len() == cases.len(), "missing ranked queries");
        for (c, r) in cases.iter().zip(&rows) {
            ensure!(
                r["query"].is_string() && c["record"]["queries"][0] == r["query"],
                "ranking case mismatch"
            );
        }
        Ok(rows)
    }

    fn ranking(&self, fixtures: &V, report: &mut V) -> Result<()> {
        let cases = fixtures["cases"]
            .as_array()
            .context("missing ranking cases")?;
        let mut sum = 0.;
        for (i, (c, r)) in cases.iter().zip(self.replay(cases, false)?).enumerate() {
            let urls: Vec<_> = r["top"]
                .as_array()
                .context("missing top")?
                .iter()
                .take(10)
                .map(|h| h["url"].as_str().context("no url"))
                .collect::<Result<_>>()?;
            let mut dcg = 0.;
            for (j, u) in urls.iter().enumerate() {
                let grade = c["grades"][*u].as_f64().context("ungraded URL")?;
                dcg += grade / ((j + 2) as f64).log2();
            }
            sum += dcg;
            report["cases"][format!("ranking/{i}")] = json!({"dcg10":(dcg*1e10).round()/1e10,"urls":hash(serde_json::to_vec(&urls)?),"count":r["top"].as_array().unwrap().len(),"all_hits":hash(serde_json::to_vec(&r["top"])?)});
        }
        report["dcg10"] = json!(sum / cases.len() as f64);
        ensure!(
            sum / cases.len() as f64 >= thresholds::MEAN_DCG10_FLOOR,
            "DCG@10 below the existing minimum"
        );
        Ok(())
    }
    fn social_command(&self, c: &V) -> Result<Command> {
        let url = c["url"].as_str().context("missing url")?;
        fs::write(
            self.home.path().join("page"),
            c["html"].as_str().context("missing page")?,
        )?;
        let mut args = vec!["extract", url, "--html", "page"];
        let cap = c["capabilities"] == true;
        if cap {
            args.push("--capabilities")
        } else {
            args.extend(["--comments", "--index", "archive"]);
        }
        if let Some(text) = c["captions"].as_str() {
            fs::write(self.home.path().join("captions"), text)?;
            args.extend(["--captions", "captions"]);
        }
        let mut cmd = self.command();
        cmd.args(args);
        Ok(cmd)
    }
    fn social(&self, c: &V) -> Result<V> {
        let url = c["url"].as_str().context("missing url")?;
        let cap = c["capabilities"] == true;
        let reject = c["reject"] == true;
        let mut doc = self.expect_json(&mut self.social_command(c)?, reject, None)?;
        if reject {
            let error = doc["error"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("no rejection reason")?;
            return Ok(json!({"rejected":true,"reason":hash(error)}));
        }
        ensure!(doc["source"] == url, "wrong source");
        if !cap {
            ensure!(
                self.call(&["extract", "--index", "archive", "--get", url], false)? == doc,
                "archive roundtrip failed"
            );
            if let Some(q) = c["query"].as_str() {
                let mut res = self.call(
                    &[
                        "extract", "--index", "archive", "--search", q, "--limit", "32",
                    ],
                    false,
                )?;
                ensure!(
                    res["results"]
                        .as_array()
                        .context("missing results")?
                        .iter()
                        .any(|r| r["source"] == url
                            && r["text"].as_str().is_some_and(|s| s.contains(q))),
                    "archive search failed"
                );
                for row in res["results"].as_array_mut().unwrap() {
                    row.as_object_mut()
                        .context("missing archive result")?
                        .remove("captured_at");
                }
                doc["archive_results"] = res["results"].take();
            }
            corpus::evidence(&doc)?;
            if let Some(item) = c.get("item") {
                corpus::validate(self, item, &doc)?;
            }
        }
        doc.sort_all_objects();
        let fields = doc.as_object_mut().context("expected object")?;
        fields.remove("captured_at");
        let mut result = json!({});
        for (k, v) in fields {
            result[k.as_str()] = json!(hash(serde_json::to_vec(v)?));
        }
        Ok(result)
    }
}
fn run(
    bin: PathBuf,
    social: bool,
    corpus: Option<PathBuf>,
    labels: Option<PathBuf>,
    clip: Option<(PathBuf, u16)>,
    contracts: bool,
    workflows: bool,
) -> Result<V> {
    let runner = Runner {
        bin: bin.canonicalize()?,
        home: tempfile::tempdir()?,
    };
    let version = runner.execute(runner.command().arg("--version"), None)?;
    ensure!(version.status.success(), "version probe failed");
    let raw = include_bytes!("../../pirgano-providers/tests/fixtures/ranking/general.json");
    let mut report = json!({"schema":1,"binary_sha256":digest(&runner.bin)?,"bytes":runner.bin.metadata()?.len(),"version":String::from_utf8(version.stdout)?.trim(),"inputs":{"ranking":hash(raw)},"cases":{},"elapsed_ms":{}});
    let suite_start = Instant::now();
    let start = Instant::now();
    runner.ranking(&serde_json::from_slice(raw)?, &mut report)?;
    report["measurements"]["ranking_us"] = json!(start.elapsed().as_micros());
    if contracts {
        let start = Instant::now();
        contracts::run(&runner, &mut report)?;
        report["measurements"]["contracts_us"] = json!(start.elapsed().as_micros());
    }
    if workflows {
        let start = Instant::now();
        search::run(&runner, &mut report)?;
        report["measurements"]["search_us"] = json!(start.elapsed().as_micros());
        let start = Instant::now();
        workflows::run(&runner, &mut report)?;
        report["measurements"]["workflows_us"] = json!(start.elapsed().as_micros());
    }
    if social {
        let social_start = Instant::now();
        let raw = include_bytes!("../fixtures/social.json");
        report["inputs"]["social"] = json!(hash(raw));
        let mut cases: Vec<V> = serde_json::from_slice(raw)?;
        if let Some(path) = corpus {
            let raw = fs::read(path)?;
            report["inputs"]["corpus"] = json!(hash(&raw));
            let input: V = serde_json::from_slice(&raw)?;
            let items = input["videos"].as_array().context("expected videos")?;
            ensure!(!items.is_empty(), "empty corpus");
            for (i, item) in items.iter().enumerate() {
                let id = item["id"].as_str().context("missing id")?;
                let user = item["author"]["uniqueId"]
                    .as_str()
                    .context("missing user")?;
                let data=json!({"__DEFAULT_SCOPE__":{"webapp.video-detail":{"itemInfo":{"itemStruct":item}}}}).to_string().replace('<',"\\u003c");
                cases.push(json!({"name":format!("corpus-{i}"),"url":format!("https://www.tiktok.com/@{user}/video/{id}"),"html":format!("<script id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\">{data}</script>"),"item":item}));
            }
        }
        for c in &cases {
            let id = format!("social/{}", c["name"].as_str().context("missing id")?);
            ensure!(report["cases"].get(&id).is_none(), "duplicate scenario");
            let start = Instant::now();
            report["cases"][&id] = runner.social(c).with_context(|| id.clone())?;
            report["elapsed_ms"][&id] = json!(start.elapsed().as_millis());
        }
        if let Some(path) = labels {
            let raw = fs::read(path)?;
            report["inputs"]["labels"] = json!(hash(&raw));
            report["cases"]["social/mentions"] =
                corpus::mentions(&runner, &cases, &serde_json::from_slice(&raw)?)?;
        }
        report["measurements"]["social_us"] = json!(social_start.elapsed().as_micros());
    }
    if let Some((path, duration)) = clip {
        let start = Instant::now();
        media::run(&runner, &path, duration, &mut report)?;
        report["measurements"]["media_us"] = json!(start.elapsed().as_micros());
    }
    report["measurements"]["suite_us"] = json!(suite_start.elapsed().as_micros());
    perf::record_children(&mut report["measurements"])?;
    Ok(report)
}
fn compare(a: &V, b: &V) -> Result<V> {
    ensure!(
        a["schema"] == 1
            && b["schema"] == 1
            && a["inputs"] == b["inputs"]
            && a["inputs"].is_object(),
        "incompatible datasets or schemas"
    );
    let cases = a["cases"].as_object().context("missing baseline")?;
    ensure!(!cases.is_empty() && b["cases"].is_object(), "missing cases");
    let mut changed = json!({});
    let mut dcg_changes = json!({});
    let mut families = std::collections::BTreeMap::new();
    let mut improved = 0;
    let mut regressed = 0;
    let ids = cases
        .keys()
        .chain(b["cases"].as_object().unwrap().keys())
        .collect::<std::collections::BTreeSet<_>>();
    for id in ids {
        let (left, right) = (&a["cases"][id], &b["cases"][id]);
        let family = id.split_once('/').map_or("other", |(name, _)| name);
        let counts = families.entry(family).or_insert_with(|| {
            std::collections::BTreeMap::from([
                ("unchanged", 0usize),
                ("changed", 0),
                ("missing", 0),
                ("added", 0),
            ])
        });
        let status = match (a["cases"].get(id), b["cases"].get(id)) {
            (None, _) => "added",
            (_, None) => "missing",
            (Some(old), Some(new)) if old == new => "unchanged",
            _ => "changed",
        };
        *counts.entry(status).or_default() += 1;
        if status != "unchanged" {
            let fields: std::collections::BTreeSet<_> = [left, right]
                .into_iter()
                .filter_map(V::as_object)
                .flat_map(|x| x.keys())
                .filter(|k| left.get(*k) != right.get(*k))
                .collect();
            changed[id] = json!(fields);
            if id.starts_with("ranking/")
                && let (Some(old), Some(new)) = (left["dcg10"].as_f64(), right["dcg10"].as_f64())
                && old != new
            {
                if new > old {
                    improved += 1;
                } else {
                    regressed += 1;
                }
                dcg_changes[id] = json!({"before":old, "after":new, "delta":new-old});
            }
        }
    }
    Ok(
        json!({"baseline":a["binary_sha256"],"candidate":b["binary_sha256"],
            "total":cases.len(),"families":families,"changed":changed,"dcg10":[a["dcg10"],b["dcg10"]],
            "ranking":{"improved":improved,"regressed":regressed,"changes":dcg_changes},
            "bytes":[a["bytes"],b["bytes"]]}),
    )
}
fn main() -> Result<()> {
    match Cli::parse().action {
        Action::Check(args) => check::check(args)?,
        Action::Bench(args) => perf::run(args)?,
        Action::BenchExtract(args) => perf::extract::run(args)?,
        Action::Tiktok(args) => println!("{}", tiktok::run(args)?),
        Action::Recognition(args) => println!("{}", recognition::run(args)?),
        Action::OcrControls(args) => println!("{}", ocr_controls::run(args)?),
        Action::Keyless {
            allow_date_drift,
            allow_legacy,
            repeat_baseline,
            repeat_candidate,
            baseline,
            candidate,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&keyless::compare(
                &baseline,
                &candidate,
                allow_date_drift,
                allow_legacy,
                repeat_baseline.as_deref().zip(repeat_candidate.as_deref()),
            )?)?
        ),
        Action::Fixtures {
            records,
            grades,
            out,
            queries,
        } => {
            write(&out, &fixtures::build(&records, &grades, queries)?)?;
        }
        Action::McpSmoke { bin, full, calls } => contracts::smoke(bin, full, calls)?,
        Action::Run {
            bin,
            out,
            social,
            contracts,
            workflows,
            corpus,
            labels,
            media,
            seconds,
        } => {
            let report = run(
                bin,
                social,
                corpus,
                labels,
                media.zip(seconds),
                contracts,
                workflows,
            )?;
            write(&out, &report)?;
            println!(
                "{} cases, DCG@10 {}",
                report["cases"].as_object().unwrap().len(),
                report["dcg10"]
            );
        }
        Action::Compare {
            baseline,
            candidate,
            out,
        } => {
            let diff = compare(&read(&baseline)?, &read(&candidate)?)?;
            if let Some(path) = out {
                write(&path, &diff)?;
            }
            println!("{diff}");
            ensure!(diff["changed"] == json!({}), "output drift detected");
        }
    }
    Ok(())
}
#[test]
fn equal_mean_still_exposes_opposing_changes() {
    let a = json!({"schema":1,"inputs":{"id":1},"dcg10":1.5,
       "cases":{"ranking/0":{"dcg10":1.0},"ranking/1":{"dcg10":2.0}}});
    let mut b = a.clone();
    b["cases"]["ranking/0"]["dcg10"] = json!(2.0);
    b["cases"]["ranking/1"]["dcg10"] = json!(1.0);
    let diff = compare(&a, &b).unwrap();
    assert_eq!(diff["ranking"]["regressed"], 1);
    assert_eq!(diff["ranking"]["improved"], 1);
    assert_eq!(diff["ranking"]["changes"]["ranking/1"]["delta"], -1.0);
    assert_eq!(diff["changed"].as_object().unwrap().len(), 2);
}
#[cfg(unix)]
#[test]
fn timeout_covers_pipes_inherited_by_background_children() {
    let runner = Runner {
        bin: PathBuf::from("/bin/sh"),
        home: tempfile::tempdir().unwrap(),
    };
    let error = runner
        .bounded(
            runner.command().args(["-c", "/bin/sleep 3 & exit 0"]),
            None,
            1,
        )
        .unwrap_err();
    assert!(error.to_string().contains("evaluation timed out"));
}

#[test]
fn detects_missing_and_changed_fields() {
    let a = json!({"schema":1,"inputs":{"id":1},"cases":{"a":{"source":1},"b":{"author":1}}});
    let mut b = a.clone();
    b["cases"]["a"]["source"] = json!(2);
    b["cases"].as_object_mut().unwrap().remove("b");
    assert_eq!(
        compare(&a, &b).unwrap()["changed"],
        json!({"a":["source"],"b":["author"]})
    );
    b["inputs"]["id"] = json!(2);
    assert!(compare(&a, &b).is_err());
}
