//! Matched first-search experiment on the external MKQA entity subset.
//! Read the pinned dataset locally. No network unless --live is explicit.
use anyhow::{Context, Result, ensure};
use bench_search::{
    dataset::{agents_suite, multilingual_suite},
    engines::{Engine, EngineConfig, QueryEngine, make_engines},
    model::Hit,
    pyrandom::PyRandom,
    text::fold,
};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::PathBuf,
    time::Duration,
};

#[path = "mkqa/reading.rs"]
mod reading;
#[path = "mkqa/verify.rs"]
mod verify;

const LANGS: [&str; 6] = ["en", "es", "fr", "de", "it", "pt"];
const SOURCE: &str = "689d25fdfaa6f03080d4e97c8f5f4c12a2f0d54e49f12ecf01cb41647928bf43";

#[derive(Parser)]
struct Args {
    /// Local uncompressed upstream mkqa.jsonl.
    dataset: PathBuf,
    #[arg(long,default_value_t=40,value_parser=clap::value_parser!(u32).range(2..=10000))]
    intents: u32,
    /// Skip this many distinct entities after shuffling and deduplicating.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=10000))]
    skip_intents: u32,
    #[arg(long, default_value_t = 290)]
    seed: i64,
    /// Optional list of upstream example IDs to exclude before sampling.
    #[arg(long, allow_hyphen_values = true, value_delimiter = ',')]
    exclude: Vec<i64>,
    /// Print selected queries for offline review.
    #[arg(long, conflicts_with = "live")]
    show_queries: bool,
    /// Verify a --keep-text recording completely offline. Supply the original sampling options.
    #[arg(long, conflicts_with_all=["live","show_queries"])]
    verify: Option<PathBuf>,
    /// Reconstruct a missing summary on stdout from a complete --verify recording.
    #[arg(long, requires = "verify")]
    reconstruct: bool,
    /// Inspect a verified run by build and source, or check page header sensitivity with --read-top.
    #[arg(long, requires = "verify", conflicts_with = "reconstruct")]
    diagnostics: bool,
    /// Blind review of first matches in the configured experiment.
    #[arg(long, requires="verify", conflicts_with_all=["reconstruct","diagnostics"])]
    review: bool,
    /// Include private question and passage text in the shuffled review packet.
    #[arg(long, requires = "review", conflicts_with = "ratings")]
    show_text: bool,
    /// One or two independent rating sheets bound to the review packet.
    #[arg(long, requires = "review")]
    ratings: Vec<PathBuf>,
    /// Run the paired build experiment or a single-build --read-top experiment.
    #[arg(long, requires = "out")]
    live: bool,
    /// Compare previews to the same web_search response with up to 1..3 readable pages.
    #[arg(long, value_parser=clap::value_parser!(u8).range(1..=3),
        conflicts_with_all=["baseline","candidate"])]
    read_top: Option<u8>,
    /// One executable for --read-top. The default experiment uses --baseline and --candidate.
    #[arg(long,requires_all=["live","read_top"])]
    bin: Option<PathBuf>,
    #[arg(long, requires = "live")]
    baseline: Option<PathBuf>,
    #[arg(long, requires = "live")]
    candidate: Option<PathBuf>,
    #[arg(long, requires = "live")]
    out: Option<PathBuf>,
    /// Save private titles, excerpts, hostnames, reported sources and any returned page text.
    #[arg(long, requires = "live")]
    keep_text: bool,
    /// Continue after the verified complete pairs in an interrupted recording into a new directory.
    #[arg(long, requires_all = ["live", "keep_text"])]
    resume_from: Option<PathBuf>,
    /// Omit the interrupted single-call slot as a miss, without ever issuing that query again.
    #[arg(long, requires_all = ["resume_from", "read_top"])]
    skip_interrupted: bool,
    /// Minimum gap after each request. The collector never retries.
    #[arg(long, default_value_t = 3000)]
    pause_ms: u64,
}

fn sha(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn tokens(text: &str) -> String {
    let words = fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!(" {words} ")
}
fn matches_answer(text: &str, answers: &BTreeSet<String>) -> bool {
    let norm = tokens(text);
    answers.iter().any(|a| norm.contains(a.as_str()))
}

#[derive(Serialize)]
struct Question {
    query: String,
    names: BTreeSet<String>,
}
#[derive(Serialize)]
struct Intent {
    id: i64,
    entity: String,
    questions: Vec<Question>,
}

fn select(record: &Value, known: &BTreeSet<String>) -> Option<Intent> {
    let id = record["example_id"].as_i64()?;
    let entity = record["answers"]["en"][0]["entity"].as_str()?;
    if !entity.starts_with('Q') {
        return None;
    }
    let mut questions = Vec::new();
    for lang in LANGS {
        let q = record["queries"][lang].as_str()?.trim();
        if q.is_empty()
            || q.chars().any(char::is_control)
            || q.contains("://")
            || known.contains(&tokens(q))
        {
            return None;
        }
        let [answer] = record["answers"][lang].as_array()?.as_slice() else {
            return None;
        };
        if answer["type"] != "entity" || answer["entity"] != entity {
            return None;
        }
        let names: BTreeSet<_> = std::iter::once(&answer["text"])
            .chain(answer["aliases"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .map(tokens)
            .filter(|s| s.chars().filter(|c| c.is_alphanumeric()).count() >= 4)
            .collect();
        if names.is_empty() || matches_answer(q, &names) {
            return None;
        }
        questions.push(Question {
            query: q.into(),
            names,
        });
    }
    Some(Intent {
        id,
        entity: entity.into(),
        questions,
    })
}

fn sample(args: &Args) -> Result<Vec<Intent>> {
    let text = fs::read_to_string(&args.dataset)?;
    ensure!(
        sha(text.as_bytes()) == SOURCE,
        "wrong MKQA version, see README"
    );
    let known = agents_suite()
        .queries
        .into_iter()
        .chain(multilingual_suite().queries)
        .map(|r| tokens(&r.query))
        .collect();
    let mut candidates = Vec::new();
    for line in text.lines() {
        let record: Value = serde_json::from_str(line)?;
        if let Some(item) = select(&record, &known)
            && !args.exclude.contains(&item.id)
        {
            candidates.push(item);
        }
    }
    cohort(
        candidates,
        args.seed,
        args.skip_intents as usize,
        args.intents as usize,
    )
}

fn cohort(
    mut candidates: Vec<Intent>,
    seed: i64,
    skip: usize,
    count: usize,
) -> Result<Vec<Intent>> {
    PyRandom::new(seed).shuffle(&mut candidates);
    let mut seen = BTreeSet::new();
    candidates.retain(|i| seen.insert(i.entity.clone()));
    ensure!(
        candidates.len().saturating_sub(skip) >= count,
        "not enough eligible questions"
    );
    Ok(candidates.into_iter().skip(skip).take(count).collect())
}

fn rank(hits: &[Hit], names: &BTreeSet<String>) -> Option<usize> {
    hits.iter()
        .take(8)
        .position(|h| matches_answer(&h.title, names) || matches_answer(&h.snippet, names))
        .map(|i| i + 1)
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.live {
        if args.read_top.is_some() {
            ensure!(args.bin.is_some(), "--live --read-top requires --bin");
        } else {
            ensure!(
                args.baseline.is_some() && args.candidate.is_some(),
                "--live requires --baseline and --candidate, or --read-top and --bin"
            );
        }
    }
    let cases = sample(&args)?;
    let selection = sha(serde_json::to_vec(&cases)?);
    let mut meta = json!({"version":1,"dataset_sha256":SOURCE,"selection_sha256":selection,
        "intents":cases.len(),"languages":LANGS,"queries":cases.len()*LANGS.len(),
        "seed":args.seed,"exclude":args.exclude,"pause_ms":args.pause_ms,"keyless":true,
        "fetches":0,"top_k":8,"web_engines":false,"harness_retries":0});
    // Keep the original protocol byte compatible on the first slice.
    if args.skip_intents > 0 {
        meta["skip_intents"] = json!(args.skip_intents);
    }
    if let Some(reads) = args.read_top {
        meta["fetches"] = json!(reads);
        meta["max_tokens"] = json!(reading::MAX_TOKENS);
    }
    if let Some(dir) = &args.verify {
        let report = if args.read_top.is_some() {
            verify::recording::<reading::Row>(dir, &cases, &meta, &args)?
        } else {
            verify::recording::<Pair>(dir, &cases, &meta, &args)?
        };
        println!("{report}");
        return Ok(());
    }
    if !args.live {
        println!("{meta}");
        if args.show_queries {
            for c in &cases {
                println!(
                    "{}",
                    json!({"example_id":c.id.to_string(),"queries":c.questions.iter().map(|q|&q.query).collect::<Vec<_>>()})
                );
            }
        }
        return Ok(());
    }
    if args.read_top.is_some() {
        run::<reading::Row>(args, cases, meta)
    } else {
        run::<Pair>(args, cases, meta)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    rank: Option<usize>,
    control_rank: Option<usize>,
    count: usize,
    failed: bool,
    warnings: usize,
    reported_html_engine: bool,
    digest: Option<String>,
}
#[derive(Serialize)]
struct Pair {
    intent: usize,
    lang: &'static str,
    candidate_first: bool,
    baseline: Observation,
    candidate: Observation,
}

#[derive(Deserialize)]
struct SearchResponse {
    results: Vec<RawResult>,
    #[serde(default)]
    warnings: Vec<String>,
}
#[derive(Deserialize)]
struct RawResult {
    title: String,
    snippet: String,
    url: String,
    #[serde(default)]
    sources: Vec<String>,
}

// Exclude place fields appended by the historical agents benchmark. Only fields
// visible as title and snippet count. Retain neither query strings nor full URLs.
fn assess(raw: &str, question: &Question, control: &Question) -> Result<(Observation, Vec<Value>)> {
    assess_response(&serde_json::from_str(raw)?, raw, question, control)
}
fn assess_response(
    response: &SearchResponse,
    raw: &str,
    question: &Question,
    control: &Question,
) -> Result<(Observation, Vec<Value>)> {
    ensure!(response.results.len() <= 8, "too many search results");
    let mut trace = Vec::new();
    let mut hits = Vec::new();
    let mut html = false;
    for r in &response.results {
        let domain = url::Url::parse(&r.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        html |= r.sources.iter().any(|source| {
            source.split(':').any(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "bing" | "duckduckgo" | "ddg" | "web_engines"
                )
            })
        });
        let hit = bench_search::engines::make_hit(&r.title, "", &r.snippet, None);
        trace.push(
            json!({"title":hit.title,"snippet":hit.snippet,"domain":domain,"sources":r.sources}),
        );
        hits.push(hit);
    }
    Ok((
        Observation {
            rank: rank(&hits, &question.names),
            control_rank: rank(&hits, &control.names),
            count: hits.len(),
            failed: false,
            warnings: response.warnings.len(),
            reported_html_engine: html,
            digest: Some(sha(raw)),
        },
        trace,
    ))
}
fn observe(
    engine: &mut Engine,
    question: &Question,
    control: &Question,
) -> (Observation, Vec<Value>) {
    engine
        .search(&question.query, 8)
        .ok()
        .and_then(|(_, raw)| assess(&raw, question, control).ok())
        .unwrap_or_else(|| {
            (
                Observation {
                    failed: true,
                    ..Default::default()
                },
                Vec::new(),
            )
        })
}
fn count(rows: &[&Pair], get: fn(&Pair) -> &Observation) -> Value {
    let n = |test: fn(&Observation) -> bool| rows.iter().filter(|row| test(get(row))).count();
    json!({"top1":n(|r|r.rank==Some(1)),"top3":n(|r|r.rank.is_some_and(|x|x<=3)),"top8":n(|r|r.rank.is_some()),
           "control_top3":n(|r|r.control_rank.is_some_and(|x|x<=3)),
           "errors":n(|r|r.failed),"empty":n(|r|!r.failed&&r.count==0),"with_warnings":n(|r|r.warnings>0),"reported_html_engine":n(|r|r.reported_html_engine)})
}
fn summarize(rows: &[&Pair], seed: i64) -> Value {
    if rows.is_empty() {
        return Value::Null;
    }
    let mut groups = BTreeMap::<usize, (i32, usize)>::new();
    let mut gained = 0;
    let mut lost = 0;
    for row in rows {
        let present = |r: &Observation| i32::from(r.rank.is_some_and(|x| x <= 3));
        let delta = present(&row.candidate) - present(&row.baseline);
        let group = groups.entry(row.intent).or_default();
        group.0 += delta;
        group.1 += 1;
        gained += usize::from(delta > 0);
        lost += usize::from(delta < 0);
    }
    let changes = groups.into_values().collect::<Vec<_>>();
    let interval = bench_search::scoring::paired_rate_interval(&changes, seed);
    json!({"n":rows.len(),"intents":changes.len(),"baseline":count(rows,|r|&r.baseline),
        "candidate":count(rows,|r|&r.candidate),"gained_top3":gained,"lost_top3":lost,
        "delta_top3":(gained as f64-lost as f64)/rows.len() as f64,"ci95_top3":interval})
}

fn schedule(intents: usize, seed: i64) -> Vec<(usize, usize)> {
    let mut order = (0..intents)
        .flat_map(|i| (0..LANGS.len()).map(move |l| (i, l)))
        .collect::<Vec<_>>();
    PyRandom::new(seed).shuffle(&mut order);
    order
}

fn control(cases: &[Intent], i: usize, l: usize) -> Result<&Question> {
    let q = &cases[i].questions[l];
    (1..cases.len())
        .map(|k| &cases[(i + k) % cases.len()].questions[l])
        .find(|other| q.names.is_disjoint(&other.names) && !matches_answer(&q.query, &other.names))
        .context("no distinct control")
}

fn report(rows: &[Pair], meta: &Value, seed: i64) -> Value {
    let mut summary = json!({"meta":meta,"all":summarize(&rows.iter().collect::<Vec<_>>(),seed),"by_language":{}});
    for lang in LANGS {
        summary["by_language"][lang] = summarize(
            &rows.iter().filter(|r| r.lang == lang).collect::<Vec<_>>(),
            seed,
        );
    }
    for (key, clean) in [
        ("without_errors", false),
        ("without_errors_or_warnings", true),
    ] {
        let paired = rows
            .iter()
            .filter(|r| {
                [&r.baseline, &r.candidate]
                    .iter()
                    .all(|o| !o.failed && (!clean || o.warnings == 0))
            })
            .collect::<Vec<_>>();
        summary[key] = summarize(&paired, seed);
    }
    summary
}

/// The same journal, pacing and checkpoint protocol protects both experiments.
/// Only the measurement, its validation and the reported quantities differ.
struct Trial<'a> {
    i: usize,
    l: usize,
    q: &'a Question,
    other: &'a Question,
}
impl<'a> Trial<'a> {
    // Both journals use this explicit marker instead of a fabricated response.
    fn gap(&self) -> Value {
        json!({"interrupted":true, "intent":self.i, "lang":LANGS[self.l]})
    }

    fn new(cases: &'a [Intent], i: usize, l: usize) -> Result<Self> {
        Ok(Self {
            i,
            l,
            q: &cases[i].questions[l],
            other: control(cases, i, l)?,
        })
    }
}

trait Measurement: Serialize + Sized {
    const METRIC: &'static str;
    const BINARIES: &'static [&'static str];
    fn interrupted(_trial: Trial<'_>) -> Result<Self> {
        anyhow::bail!("cannot skip an interrupted paired experiment")
    }
    fn measure(engines: &mut [Engine], trial: Trial<'_>, meta: &Value) -> Result<(Self, Value)>;
    fn check(public: &Value, trace: &Value, trial: Trial<'_>, meta: &Value) -> Result<Self>;
    fn summarize(rows: &[Self], meta: &Value, seed: i64) -> Value;
    fn inspect(
        args: &Args,
        cases: &[Intent],
        rows: &[Self],
        traces: &str,
        summary: &Value,
    ) -> Result<Value>;
}

impl Measurement for Pair {
    const METRIC: &'static str = "entity_mention_at_3_v1";
    const BINARIES: &'static [&'static str] = &["baseline", "candidate"];
    fn measure(engines: &mut [Engine], trial: Trial<'_>, meta: &Value) -> Result<(Self, Value)> {
        let Trial { i, l, q, other } = trial;
        let first = (i + l) % 2;
        let mut observed = [Observation::default(), Observation::default()];
        let mut traces = [Vec::new(), Vec::new()];
        for arm in [first, 1 - first] {
            if arm != first {
                std::thread::sleep(Duration::from_millis(
                    meta["pause_ms"].as_u64().context("missing pause")?,
                ));
            }
            (observed[arm], traces[arm]) = observe(&mut engines[arm], q, other);
            ensure!(
                !observed[arm].reported_html_engine,
                "reported HTML search source in keyless run"
            );
        }
        let [baseline, candidate] = observed;
        let row = Pair {
            intent: i,
            lang: LANGS[l],
            candidate_first: first == 1,
            baseline,
            candidate,
        };
        let trace = json!({"intent":i,"lang":LANGS[l],"baseline":traces[0],"candidate":traces[1]});
        Ok((row, trace))
    }
    fn check(public: &Value, trace: &Value, trial: Trial<'_>, _: &Value) -> Result<Self> {
        verify::check_pair(public, trace, trial)
    }
    fn summarize(rows: &[Self], meta: &Value, seed: i64) -> Value {
        report(rows, meta, seed)
    }
    fn inspect(
        args: &Args,
        cases: &[Intent],
        rows: &[Self],
        traces: &str,
        summary: &Value,
    ) -> Result<Value> {
        verify::inspect_pairs(args, cases, rows, traces, summary)
    }
}

fn run<R: Measurement>(args: Args, cases: Vec<Intent>, mut meta: Value) -> Result<()> {
    let out = args.out.context("missing output directory")?;
    let order = schedule(cases.len(), args.seed);
    // Fail before launching MCP if a language has no independent foil.
    for &(i, l) in &order {
        Trial::new(&cases, i, l)?;
    }
    meta["schedule_sha256"] = json!(sha(serde_json::to_vec(&order)?));
    meta["timeout_seconds"] = json!(15);
    meta["keep_text"] = json!(args.keep_text);
    meta["metric"] = json!(R::METRIC);
    meta["errors_as_misses"] = json!(true);
    let mut binaries = Vec::new();
    for &role in R::BINARIES {
        let file = match role {
            "baseline" => &args.baseline,
            "candidate" => &args.candidate,
            "bin" => &args.bin,
            _ => anyhow::bail!("unknown role"),
        };
        let path = file.as_ref().context("missing binary")?.canonicalize()?;
        meta[format!("{role}_sha256")] = json!(sha(fs::read(&path)?));
        binaries.push((role, path));
    }
    let checkpoint = args
        .resume_from
        .as_deref()
        .map(|dir| verify::checkpoint::<R>(dir, &cases, &meta, &order, args.skip_interrupted))
        .transpose()?;
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(&out)?;
    let temp = tempfile::tempdir()?;
    let mut engines = vec![];
    for (role, path) in &binaries {
        let config = EngineConfig {
            engines: "pirgano",
            bin: path.to_str().context("non-UTF8 path")?,
            free_search: "",
            timeout: 15.,
            web_engines: false,
        };
        let home = temp.path().join(role);
        fs::create_dir(&home)?;
        let mut engine = make_engines(&config, &home)
            .map_err(anyhow::Error::msg)?
            .pop()
            .context("missing engine")?;
        engine
            .mcp
            .start()
            .map_err(|_| anyhow::anyhow!("could not start MCP"))?;
        engines.push(engine);
    }
    let collector = sha(fs::read(std::env::current_exe()?)?);
    let started = chrono::Utc::now().to_rfc3339();
    let mut log = fs::File::create_new(out.join("rows.jsonl"))?;
    // Keep ownership across the pauses too, when there is no active call.
    log.try_lock().context("could not lock the new recording")?;
    let mut rows = Vec::new();
    let mut replay = args
        .keep_text
        .then(|| fs::File::create_new(out.join("private.jsonl")))
        .transpose()?;
    if let Some(saved) = checkpoint {
        // Claim once all preflight steps have succeeded. A competing
        // continuation cannot publish a valid prefix in its own directory.
        saved.claim()?;
        meta = saved.meta;
        if meta.get("resumes").is_none() {
            meta["resumes"] = json!([]);
        }
        let mut segment = json!({
            "started":started,"after_pairs":saved.rows.len(),"experiment_sha256":collector,
            "fresh_caches":true, "previous_rows_modified":saved.modified,
            "rows_sha256":sha(&saved.log),"private_sha256":sha(&saved.traces)
        });
        if args.skip_interrupted {
            segment["skipped_in_flight"] = json!(saved.rows.len() + 1);
        }
        meta["resumes"]
            .as_array_mut()
            .context("invalid resume log")?
            .push(segment);
        log.write_all(saved.log.as_bytes())?;
        let trace_log = replay.as_mut().context("resuming requires --keep-text")?;
        trace_log.write_all(saved.traces.as_bytes())?;
        rows = saved.rows;
        if args.skip_interrupted {
            let (i, l) = order[rows.len()];
            let trial = Trial::new(&cases, i, l)?;
            let marker = trial.gap();
            rows.push(R::interrupted(trial)?);
            writeln!(trace_log, "{marker}")?;
            writeln!(log, "{marker}")?;
            eprintln!(
                "Skipped interrupted slot {} without sending it again.",
                rows.len()
            );
        }
        eprintln!(
            "Validated {} scheduled slots. {} remaining.",
            rows.len(),
            order.len() - rows.len()
        );
    } else {
        meta["started"] = json!(started);
        meta["experiment_sha256"] = json!(collector);
    }
    fs::write(out.join("meta.json"), serde_json::to_vec_pretty(&meta)?)?;
    let pending = out.join("in-flight");
    let pause = Duration::from_millis(args.pause_ms);
    for (i, l) in order.into_iter().skip(rows.len()) {
        let trial = Trial::new(&cases, i, l)?;
        if !rows.is_empty() {
            std::thread::sleep(pause);
        }
        writeln!(fs::File::create_new(&pending)?, "{}", rows.len() + 1)?;
        let (row, trace) = R::measure(&mut engines, trial, &meta)?;
        if let Some(t) = replay.as_mut() {
            writeln!(t, "{trace}")?;
        }
        writeln!(log, "{}", serde_json::to_string(&row)?)?;
        rows.push(row);
        fs::remove_file(&pending)?;
        if rows.len().is_multiple_of(6) {
            eprintln!("{}/{} rows", rows.len(), cases.len() * LANGS.len());
        }
    }
    for engine in &mut engines {
        engine.mcp.close();
    }
    // A full schedule can no longer be resumed. Release the Windows file
    // lock before reading rows again for the final checksum.
    drop(log);
    for (role, path) in &binaries {
        ensure!(
            meta[format!("{role}_sha256")] == sha(fs::read(path)?),
            "executable changed during run"
        );
    }
    let mut summary = R::summarize(&rows, &meta, args.seed);
    if replay.is_some() {
        summary["private_sha256"] = json!(sha(fs::read(out.join("private.jsonl"))?));
    }
    summary["rows_sha256"] = json!(sha(fs::read(out.join("rows.jsonl"))?));
    fs::write(
        out.join("summary.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    println!("{}", summary["all"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bench_search::engines::make_hit;

    #[test]
    fn consecutive_cohorts_share_no_entities_and_reject_short_samples() {
        let rows = || {
            (0..15)
                .map(|id| Intent {
                    id,
                    entity: format!("Q{}", id / 3),
                    questions: vec![],
                })
                .collect::<Vec<_>>()
        };
        let ids = |skip, count| {
            cohort(rows(), 290, skip, count)
                .unwrap()
                .into_iter()
                .map(|r| r.entity)
                .collect::<Vec<_>>()
        };
        let both = [ids(0, 2), ids(2, 3)].concat();
        assert_eq!(both, ids(0, 5));
        assert_eq!(both.into_iter().collect::<BTreeSet<_>>().len(), 5);
        assert!(cohort(rows(), 290, 3, 3).is_err());
    }

    fn query() -> Value {
        let mut row = json!({"example_id":-98,"queries":{},"answers":{}});
        for lang in LANGS {
            row["queries"][lang] = json!("Who wrote the book?");
            row["answers"][lang] = json!([{"entity":"Q123","type":"entity","text":"Ana Pérez","aliases":["Ana","Ana Maria Perez"]}]);
        }
        row
    }

    #[test]
    fn only_score_literal_fields_and_keep_domain() {
        let case = select(&query(), &BTreeSet::new()).unwrap();
        let q = &case.questions[0];
        let raw = json!({"results":[{"title":"Author","snippet":"Bio","url":"https://example.org/Ana-Perez?secret","sources":["people:bing"],"place":{"name":"Ana Pérez"}}],"warnings":["private warning"]});
        let (seen, trace) = assess(&raw.to_string(), q, q).unwrap();
        assert_eq!(seen.rank, None);
        assert!(seen.reported_html_engine);
        assert_eq!(seen.warnings, 1);
        assert_eq!(trace[0]["domain"], "example.org");
        assert!(!trace[0].to_string().contains("secret"));
        assert!(assess("{}", q, q).is_err());
    }
    #[test]
    fn shuffled_pairs_are_balanced_and_repeatable() {
        let order = schedule(40, 290);
        assert_eq!(order, schedule(40, 290));
        assert_eq!(order.iter().collect::<BTreeSet<_>>().len(), 240);
        assert!(order.iter().take(6).any(|p| p.0 != order[0].0));
        for l in 0..6 {
            assert_eq!(
                order
                    .iter()
                    .filter(|&&(i, j)| j == l && (i + j) % 2 == 1)
                    .count(),
                20
            );
        }
        for i in 0..40 {
            assert_eq!(
                order
                    .iter()
                    .filter(|&&(j, l)| j == i && (i + l) % 2 == 1)
                    .count(),
                3
            );
        }
        assert!(summarize(&[], 290).is_null());
    }

    #[test]
    fn aliases_are_bounded_and_do_not_join_across_fields() {
        let sample = select(&query(), &BTreeSet::new()).unwrap();
        let names = &sample.questions[2].names;
        let hit =
            |title: &str, text: &str| make_hit(title, "https://example.org/ana-perez", text, None);
        assert_eq!(
            rank(&[hit("Ana", "Perez"), hit("Ana Pérezcano", "Ana")], names),
            None
        );
        assert_eq!(
            rank(&[hit("A", ""), hit("Biography", "Ana—María Pérez")], names),
            Some(2)
        );
        assert_eq!(
            rank(
                &[vec![hit("", ""); 8], vec![hit("Ana Pérez", "")]].concat(),
                names
            ),
            None
        );
    }

    #[test]
    fn each_language_must_have_one_unseen_answer_to_the_same_question() {
        for (path, bad) in [
            ("/queries/pt", json!("Who is Ana Pérez?")),
            ("/queries/de", Value::Null),
            ("/answers/it/0/entity", json!("Q999")),
            ("/answers/fr/0/type", json!("number")),
            ("/answers/es", json!([])),
        ] {
            let mut r = query();
            *r.pointer_mut(path).unwrap() = bad;
            assert!(select(&r, &BTreeSet::new()).is_none());
        }
        assert!(select(&query(), &BTreeSet::from([tokens("Who wrote the book")])).is_none());
    }

    #[test]
    fn third_position_counts_and_resampling_preserves_translations() {
        let rows: Vec<_> = LANGS
            .into_iter()
            .enumerate()
            .map(|(i, lang)| Pair {
                intent: 0,
                lang,
                candidate_first: i % 2 == 1,
                baseline: Observation {
                    rank: Some(4),
                    count: 4,
                    ..Default::default()
                },
                candidate: Observation {
                    rank: (i < 3).then_some(3),
                    count: 3,
                    ..Default::default()
                },
            })
            .collect();
        let summary = summarize(&rows.iter().collect::<Vec<_>>(), 290);
        assert_eq!(summary["ci95_top3"], json!([0.5, 0.5]));
        assert_eq!(summary["gained_top3"], 3);
        assert_eq!(summary["baseline"]["top3"], 0);
        assert_eq!(summary["baseline"]["top8"], 6);
    }
}
