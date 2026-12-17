//! Offline verification of the private first-search trace. The trace is
//! intentionally redacted, so raw transport digests are identifiers only.
use super::*;
use std::path::Path;

fn hash_present(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(super) fn check_arm(
    row: &Value,
    trace: &Value,
    q: &Question,
    other: &Question,
) -> Result<Observation> {
    let recorded: Observation = serde_json::from_value(row.clone())?;
    ensure!(
        !recorded.reported_html_engine,
        "reported HTML search source"
    );
    let mut hits = trace.as_array().context("missing trace hits")?.clone();
    if recorded.failed {
        ensure!(
            recorded.rank.is_none()
                && recorded.control_rank.is_none()
                && recorded.digest.is_none()
                && recorded.count == 0
                && recorded.warnings == 0
                && hits.is_empty(),
            "a tool error cannot have hits"
        );
        return Ok(recorded);
    }
    ensure!(hash_present(&row["digest"]), "missing raw response digest");
    for hit in &mut hits {
        ensure!(
            hit.as_object().is_some_and(|v| v.len() == 4)
                && hit["title"].is_string()
                && hit["snippet"].is_string()
                && hit["sources"].is_array()
                && hit
                    .get("domain")
                    .is_some_and(|v| v.is_string() || v.is_null()),
            "invalid private trace"
        );
        hit["url"] = json!("");
    }
    let raw = json!({"results":hits}).to_string();
    let (observed, _) = assess(&raw, q, other)?;
    ensure!(
        !observed.reported_html_engine
            && observed.rank == recorded.rank
            && observed.control_rank == recorded.control_rank
            && observed.count == recorded.count,
        "ranks or source markers changed"
    );
    Ok(recorded)
}

pub(super) fn check_pair(public: &Value, private: &Value, trial: Trial<'_>) -> Result<Pair> {
    let Trial { i, l, q, other } = trial;
    for v in [public, private] {
        ensure!(
            v["intent"] == i && v["lang"] == LANGS[l],
            "unexpected question or order"
        );
    }
    let candidate_first = (i + l) % 2 == 1;
    ensure!(
        public["candidate_first"] == candidate_first,
        "arm order changed"
    );
    Ok(Pair {
        intent: i,
        lang: LANGS[l],
        candidate_first,
        baseline: check_arm(&public["baseline"], &private["baseline"], q, other)?,
        candidate: check_arm(&public["candidate"], &private["candidate"], q, other)?,
    })
}

pub(super) struct Checkpoint<R> {
    marker: PathBuf,
    pub modified: Option<String>,
    pub meta: Value,
    pub log: String,
    pub traces: String,
    pub rows: Vec<R>,
}

impl<R> Checkpoint<R> {
    pub(super) fn claim(&self) -> Result<()> {
        // This is next to the source directory. The old recording stays
        // intact and the marker contains neither text nor local paths.
        fs::File::create_new(&self.marker)
            .context("cannot claim this checkpoint, continue from its latest recording")?;
        Ok(())
    }
}

fn check_segments(meta: &Value, log: &str, traces: &str) -> Result<()> {
    let Some(history) = meta.get("resumes") else {
        return Ok(());
    };
    let mut last = 0;
    let offsets = |text: &str| {
        text.match_indices('\n')
            .map(|(i, _)| i + 1)
            .collect::<Vec<_>>()
    };
    let rows = offsets(log);
    let private = offsets(traces);
    for entry in history.as_array().context("missing resume log")? {
        let n = usize::try_from(
            entry["after_pairs"]
                .as_u64()
                .context("missing checkpoint index")?,
        )?;
        ensure!(
            n > 0
                && n >= last
                && n <= rows.len()
                && n <= private.len()
                && hash_present(&entry["experiment_sha256"])
                && entry["started"].is_string()
                && entry["rows_sha256"] == sha(&log[..rows[n - 1]])
                && entry["private_sha256"] == sha(&traces[..private[n - 1]]),
            "checkpoint history does not match the recorded prefix"
        );
        last = if let Some(position) = entry.get("skipped_in_flight") {
            ensure!(
                position == n + 1 && n < rows.len() && n < private.len(),
                "invalid interrupted position"
            );
            n + 1
        } else {
            n
        };
    }
    Ok(())
}

fn parsed_rows<R: Measurement>(
    log: &str,
    traces: &str,
    cases: &[Intent],
    order: &[(usize, usize)],
    meta: &Value,
) -> Result<Vec<R>> {
    let mut rows = Vec::new();
    let mut skipped: BTreeSet<_> = meta["resumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|segment| segment["skipped_in_flight"].as_u64())
        .collect();
    for ((&(i, l), line), text) in order.iter().zip(log.lines()).zip(traces.lines()) {
        let trial = Trial::new(cases, i, l)?;
        if skipped.remove(&(rows.len() as u64 + 1)) {
            let marker = trial.gap().to_string();
            ensure!(
                line == marker && text == marker,
                "expected matching interruption markers"
            );
            rows.push(R::interrupted(trial)?);
            continue;
        }
        let row = R::check(
            &serde_json::from_str(line)?,
            &serde_json::from_str(text)?,
            trial,
            meta,
        )
        .with_context(|| format!("row {}", rows.len() + 1))?;
        rows.push(row);
    }
    ensure!(skipped.is_empty(), "missing interruption marker");
    Ok(rows)
}

fn read_lock(dir: &Path) -> Result<fs::File> {
    let rows = fs::File::open(dir.join("rows.jsonl"))?;
    rows.try_lock_shared()
        .context("recording is active or cannot be locked")?;
    Ok(rows)
}

// Read and validate both traces before creating the destination or
// launching an engine. Never truncate the source or repeat a completed pair.
pub(super) fn checkpoint<R: Measurement>(
    dir: &Path,
    cases: &[Intent],
    expected: &Value,
    order: &[(usize, usize)],
    skip_interrupted: bool,
) -> Result<Checkpoint<R>> {
    let _guard = read_lock(dir)?;
    let mut name = dir.canonicalize()?.into_os_string();
    name.push(".continued");
    let marker = PathBuf::from(name);
    ensure!(
        !marker.try_exists()?,
        "checkpoint was already continued, select the latest recording"
    );
    ensure!(
        !dir.join("summary.json").try_exists()?,
        "recording already complete"
    );
    let pending = dir.join("in-flight");
    ensure!(
        pending.try_exists()? == skip_interrupted,
        "interrupted slot requires explicit --skip-interrupted with --read-top and its original marker"
    );
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?;
    let mut protocol = meta.clone();
    let fields = protocol.as_object_mut().context("invalid metadata")?;
    fields.remove("resumes");
    fields.remove("started");
    fields.remove("experiment_sha256");
    ensure!(
        &protocol == expected
            && meta["keep_text"] == true
            && hash_present(&meta["experiment_sha256"])
            && meta["started"].is_string(),
        "different sampling, protocol, or executable"
    );
    let log = fs::read_to_string(dir.join("rows.jsonl"))?;
    let traces = fs::read_to_string(dir.join("private.jsonl"))?;
    let n = log.lines().count();
    ensure!(
        n > 0
            && n < order.len()
            && log.ends_with('\n')
            && traces.ends_with('\n')
            && traces.lines().count() == n,
        "need a complete matching prefix of the two logs"
    );
    check_segments(&meta, &log, &traces)?;
    if skip_interrupted {
        ensure!(
            R::BINARIES == ["bin"] && fs::read_to_string(pending)? == format!("{}\n", n + 1),
            "in-flight marker must identify exactly the next single-call slot"
        );
    }
    let modified = dir
        .join("rows.jsonl")
        .metadata()?
        .modified()
        .ok()
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
    let rows = parsed_rows::<R>(&log, &traces, cases, order, &meta)?;
    Ok(Checkpoint {
        marker,
        modified,
        meta,
        log,
        traces,
        rows,
    })
}
pub(super) fn recording<R: Measurement>(
    dir: &Path,
    cases: &[Intent],
    expected: &Value,
    args: &Args,
) -> Result<Value> {
    let seed = args.seed;
    let _guard = read_lock(dir)?;
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?;
    ensure!(
        meta.get("skip_intents") == expected.get("skip_intents"),
        "metadata mismatch in skip_intents"
    );
    for (field, value) in expected.as_object().context("invalid expected metadata")? {
        ensure!(&meta[field] == value, "metadata mismatch in {field}");
    }
    let schedule = schedule(cases.len(), seed);
    ensure!(
        meta["schedule_sha256"] == sha(serde_json::to_vec(&schedule)?)
            && meta["keep_text"] == true
            && meta["errors_as_misses"] == true
            && meta["timeout_seconds"] == 15
            && meta["metric"] == R::METRIC
            && meta.get("max_tokens") == expected.get("max_tokens"),
        "expected the pinned --keep-text protocol"
    );
    for &role in R::BINARIES.iter().chain(["experiment"].iter()) {
        ensure!(
            hash_present(&meta[format!("{role}_sha256")]),
            "missing hash for {role}"
        );
    }
    let log = fs::read_to_string(dir.join("rows.jsonl"))?;
    let texts = fs::read_to_string(dir.join("private.jsonl"))?;
    ensure!(
        log.lines().count() == schedule.len() && texts.lines().count() == schedule.len(),
        "incomplete recording"
    );
    check_segments(&meta, &log, &texts)?;
    let rows = parsed_rows::<R>(&log, &texts, cases, &schedule, &meta)?;
    let mut summary = R::summarize(&rows, &meta, seed);
    summary["private_sha256"] = json!(sha(&texts));
    summary["rows_sha256"] = json!(sha(&log));
    if args.reconstruct {
        ensure!(
            !dir.join("summary.json").try_exists()?,
            "a summary already exists, use --verify alone"
        );
        summary["reconstructed_offline"] = json!(true);
        return Ok(summary);
    }
    ensure!(
        serde_json::to_vec_pretty(&summary)? == fs::read(dir.join("summary.json"))?,
        "summary, input hashes or scores changed"
    );
    R::inspect(args, cases, &rows, &texts, &summary)
}
pub(super) fn inspect_pairs(
    args: &Args,
    cases: &[Intent],
    pairs: &[Pair],
    texts: &str,
    summary: &Value,
) -> Result<Value> {
    let meta = &summary["meta"];
    if args.review {
        return review_mentions(args, cases, pairs, texts, summary);
    }
    let mut verified = json!({"verified_pairs":pairs.len(),"selection_sha256":meta["selection_sha256"],
        "ranks_recomputed":true,"all":summary["all"]});
    if args.diagnostics {
        verified["diagnostics"] = breakdown(pairs, meta, texts, args.seed)?;
    }
    Ok(verified)
}

pub(super) fn first_mention(
    question: &Question,
    observed: &Observation,
    hits: &Value,
    cutoff: usize,
) -> Result<Option<bench_search::ratings::MentionCard>> {
    let Some(rank) = observed.rank.filter(|r| (1..=cutoff).contains(r)) else {
        return Ok(None);
    };
    let hit = &hits[rank - 1];
    let title = hit["title"].as_str().context("missing title")?;
    let snippet = hit["snippet"].as_str().context("missing snippet")?;
    let folded = [tokens(title), tokens(snippet)];
    let matched_names = question
        .names
        .iter()
        .filter(|s| folded.iter().any(|text| text.contains(s.as_str())))
        .map(|s| s.trim().to_owned())
        .collect();
    Ok(Some(bench_search::ratings::MentionCard {
        query: question.query.clone(),
        title: title.to_owned(),
        snippet: snippet.to_owned(),
        matched_names,
    }))
}

// Operate only on a verified recording. All 6 translations of an intent
// are retained and the first matching result is chosen by rank, never grade.
fn review_mentions(
    args: &Args,
    cases: &[Intent],
    pairs: &[Pair],
    texts: &str,
    summary: &Value,
) -> Result<Value> {
    let mut queries = BTreeMap::new();
    for (row, line) in pairs.iter().zip(texts.lines()) {
        let trace: Value = serde_json::from_str(line)?;
        let l = LANGS
            .iter()
            .position(|k| *k == row.lang)
            .context("unknown language")?;
        let question = &cases[row.intent].questions[l];
        let cards = [
            first_mention(question, &row.baseline, &trace["baseline"], 3)?,
            first_mention(question, &row.candidate, &trace["candidate"], 3)?,
        ];
        let key = (row.intent, row.lang.to_owned());
        ensure!(queries.insert(key, cards).is_none(), "repeated question");
    }
    ensure!(
        queries.len() == cases.len() * LANGS.len(),
        "missing question"
    );
    let sources = ["baseline", "candidate"].map(|role| {
        json!({
            "selection_sha256":summary["meta"]["selection_sha256"],
            "rows_sha256":summary["rows_sha256"],"private_sha256":summary["private_sha256"],
            "executable_sha256":summary["meta"][format!("{role}_sha256")],
            "metric":summary["meta"]["metric"]
        })
    });
    bench_search::ratings::review_mentions(
        bench_search::ratings::MentionSelection::FirstThree,
        sources,
        queries,
        args.seed as u64,
        args.show_text,
        &args.ratings,
    )
}

// These are descriptive slices of the same experiment. Start a new slice
// at each verified checkpoint, without weighting the segments equally.
fn breakdown(pairs: &[Pair], meta: &Value, texts: &str, seed: i64) -> Result<Value> {
    let by_order = |candidate_first: bool| {
        summarize(
            &pairs
                .iter()
                .filter(|p| p.candidate_first == candidate_first)
                .collect::<Vec<_>>(),
            seed,
        )
    };
    let mut first = 0;
    let mut segments = vec![];
    let stops = meta["resumes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            r["after_pairs"]
                .as_u64()
                .context("missing segment boundary")
        })
        .chain(std::iter::once(Ok(pairs.len() as u64)));
    for stop in stops {
        let end = usize::try_from(stop?)?;
        let block = pairs.get(first..end).context("invalid segment boundary")?;
        if !block.is_empty() {
            segments.push(json!({"first_pair":first+1,"last_pair":end,
                "all":summarize(&block.iter().collect::<Vec<_>>(),seed)}));
        }
        first = end;
    }
    let mut sources = [SourceCounts::default(), SourceCounts::default()];
    for (pair, line) in pairs.iter().zip(texts.lines()) {
        let trace: Value = serde_json::from_str(line)?;
        sources[0].add(&pair.baseline, &trace["baseline"])?;
        sources[1].add(&pair.candidate, &trace["candidate"])?;
    }
    Ok(
        json!({"segments":segments,"by_first":{"baseline":by_order(false),
        "candidate":by_order(true)},"sources":{"baseline":sources[0],"candidate":sources[1]}}),
    )
}

#[derive(Default, Serialize)]
struct SourceCounts {
    results: usize,
    top3_chars: usize,
    with_wikipedia: usize,
    with_wikidata: usize,
    top3_mention_wikipedia: usize,
    top3_mention_wikidata: usize,
    top3_mention_other: usize,
}

impl SourceCounts {
    fn add(&mut self, obs: &Observation, hits: &Value) -> Result<()> {
        let hits = hits.as_array().context("missing source hits")?;
        let mut wiki = false;
        let mut data = false;
        self.results += hits.len();
        for (index, hit) in hits.iter().enumerate() {
            let host = hit["domain"].as_str().unwrap_or("").trim_end_matches('.');
            let wp = host == "wikipedia.org" || host.ends_with(".wikipedia.org");
            let wd = host == "wikidata.org" || host.ends_with(".wikidata.org");
            wiki |= wp;
            data |= wd;
            if index < 3 {
                for field in ["title", "snippet"] {
                    self.top3_chars += hit[field]
                        .as_str()
                        .context("missing trace text")?
                        .chars()
                        .count();
                }
                if obs.rank == Some(index + 1) {
                    if wp {
                        self.top3_mention_wikipedia += 1;
                    } else if wd {
                        self.top3_mention_wikidata += 1;
                    } else {
                        self.top3_mention_other += 1;
                    }
                }
            }
        }
        self.with_wikipedia += usize::from(wiki);
        self.with_wikidata += usize::from(data);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(name: &str) -> Question {
        Question {
            query: "Who performed it?".to_owned(),
            names: BTreeSet::from([tokens(name)]),
        }
    }
    #[test]
    fn recovery_requires_a_complete_matching_prefix_before_live_collection() -> Result<()> {
        let cases: Vec<_> = ["Sofía", "Thomas"]
            .iter()
            .enumerate()
            .map(|(i, name)| Intent {
                id: i as i64,
                entity: format!("Q{}", i + 1),
                questions: LANGS.iter().map(|_| item(name)).collect(),
            })
            .collect();
        let order = schedule(cases.len(), 290);
        let (i, l) = order[0];
        let observed = json!({"failed":false,"rank":null,"control_rank":null,"count":0,
          "warnings":0,"reported_html_engine":false,"digest":sha("response")});
        let line = format!(
            "{}\n",
            json!({"intent":i,"lang":LANGS[l],"candidate_first":(i+l)%2==1,
          "baseline":observed,"candidate":observed})
        );
        let text = format!(
            "{}\n",
            json!({"intent":i,"lang":LANGS[l],"baseline":[],"candidate":[]})
        );
        let protocol = json!({"keep_text":true,"pause_ms":3000,"baseline_sha256":sha("old"),
            "candidate_sha256":sha("new")});
        let mut meta = protocol.clone();
        meta["started"] = json!("2026-01-01T00:00:00Z");
        meta["experiment_sha256"] = json!(sha("collector"));
        let temp = tempfile::tempdir()?;
        let location = temp.path().join("recording");
        fs::create_dir(&location)?;
        let dir = location.as_path();
        fs::write(dir.join("meta.json"), meta.to_string())?;
        fs::write(dir.join("rows.jsonl"), &line)?;
        fs::write(dir.join("private.jsonl"), &text)?;
        let read = || checkpoint::<Pair>(dir, &cases, &protocol, &order, false);
        let writer = fs::File::options()
            .write(true)
            .open(dir.join("rows.jsonl"))?;
        writer.try_lock()?;
        assert!(read().is_err());
        drop(writer);
        let saved = read()?;
        assert_eq!(
            (saved.log, saved.traces, saved.rows.len()),
            (line.clone(), text.clone(), 1)
        );
        for key in ["baseline_sha256", "candidate_sha256", "pause_ms"] {
            let mut different = protocol.clone();
            different[key] = Value::Null;
            assert!(checkpoint::<Pair>(dir, &cases, &different, &order, false).is_err());
        }
        fs::write(dir.join("in-flight"), "2\n")?;
        assert!(read().is_err());
        assert!(checkpoint::<Pair>(dir, &cases, &protocol, &order, true).is_err());
        fs::remove_file(dir.join("in-flight"))?;
        for broken in [String::new(), text.trim().to_owned(), text.repeat(2)] {
            fs::write(dir.join("private.jsonl"), broken)?;
            assert!(read().is_err());
        }
        fs::write(dir.join("private.jsonl"), &text)?;
        let mut reversed = order.clone();
        reversed.swap(0, 1);
        assert!(checkpoint::<Pair>(dir, &cases, &protocol, &reversed, false).is_err());
        fs::write(dir.join("summary.json"), "{}")?;
        assert!(read().is_err());
        fs::remove_file(dir.join("summary.json"))?;
        let first = read()?;
        let competitor = read()?;
        first.claim()?;
        assert!(competitor.claim().is_err());
        assert!(read().is_err());
        meta["resumes"] = json!([{"after_pairs":1,"started":"2026-01-01T00:03:00Z",
          "experiment_sha256":sha("second"),"rows_sha256":sha(&line),"private_sha256":sha(&text)}]);
        check_segments(&meta, &line, &text)?;
        assert!(check_segments(&meta, &line, &format!(" {text}")).is_err());
        assert!(check_segments(&meta, &format!(" {line}"), &text).is_err());
        Ok(())
    }

    #[test]
    fn reviews_only_the_first_visible_matching_name_within_the_cutoff() -> Result<()> {
        let question = Question {
            query: "Who designed the building?".into(),
            names: BTreeSet::from([
                " sofia ".into(),
                " sofia dubois ".into(),
                " unrelated ".into(),
            ]),
        };
        let hits = json!([{}, {}, {"title":"Architect","snippet":"Designed by Sofía Dubois.",
            "domain":"private.example","sources":["hidden"]},{"title":"Another","snippet":"Sofia"}]);
        let mut obs = Observation {
            rank: Some(3),
            ..Default::default()
        };
        let card = first_mention(&question, &obs, &hits, 3)?.unwrap();
        assert_eq!(card.matched_names, ["sofia", "sofia dubois"]);
        let as_text = serde_json::to_string(&card)?;
        assert!(!as_text.contains("private.example") && !as_text.contains("hidden"));
        obs.rank = Some(4);
        assert!(first_mention(&question, &obs, &hits, 3)?.is_none());
        obs.rank = None;
        assert!(first_mention(&question, &obs, &hits, 3)?.is_none());
        Ok(())
    }

    #[test]
    fn diagnostics_preserve_pair_order_gaps_and_source_denominators() -> Result<()> {
        let pairs = [true, false, false]
            .into_iter()
            .enumerate()
            .map(|(i, first)| Pair {
                intent: i,
                lang: "es",
                candidate_first: first,
                baseline: Observation::default(),
                candidate: Observation {
                    rank: Some(i + 1),
                    count: 4,
                    ..Default::default()
                },
            })
            .collect::<Vec<_>>();
        let hits = [
            "fr.wikipedia.org",
            "www.wikidata.org",
            "notwikipedia.org",
            "other.example",
        ]
        .map(|d| json!({"title":"á","snippet":"秘密","domain":d,"sources":[]}));
        let traces = format!("{}\n", json!({"baseline":[],"candidate":hits})).repeat(3);
        let meta = json!({"resumes":[{"after_pairs":1},{"after_pairs":1}]});
        let d = breakdown(&pairs, &meta, &traces, 290)?;
        assert_eq!(d["segments"].as_array().unwrap().len(), 2);
        assert_eq!(d["segments"][1]["first_pair"], 2);
        assert_eq!(d["segments"][1]["last_pair"], 3);
        assert_eq!(d["segments"][1]["all"]["gained_top3"], 2);
        assert_eq!(d["by_first"]["candidate"]["n"], 1);
        assert_eq!(d["by_first"]["baseline"]["n"], 2);
        let src = &d["sources"]["candidate"];
        assert_eq!(src["results"], 12);
        assert_eq!(src["top3_chars"], 27);
        assert_eq!(src["with_wikipedia"], 3);
        assert_eq!(src["with_wikidata"], 3);
        for key in [
            "top3_mention_wikipedia",
            "top3_mention_wikidata",
            "top3_mention_other",
        ] {
            assert_eq!(src[key], 1);
        }
        assert!(!d.to_string().contains("秘密"));
        assert!(!d.to_string().contains("fr.wikipedia.org"));
        Ok(())
    }

    #[test]
    fn checks_true_and_control_rank_and_tool_failures() -> Result<()> {
        let q = item("Sofía");
        let control = item("Thomas");
        let trace = json!([{"domain":"example.test","sources":[],"title":"Thomas","snippet":"Notes"},
                         {"domain":null,"sources":[],"title":"Stage","snippet":"Sofia!"}]);
        let mut row = json!({"rank":2,"control_rank":1,"count":2,"failed":false,
                        "digest":sha("raw"),"warnings":1,"reported_html_engine":false});
        check_arm(&row, &trace, &q, &control)?;
        for key in ["rank", "control_rank", "count"] {
            let mut bad = row.clone();
            bad[key] = json!(3);
            assert!(check_arm(&bad, &trace, &q, &control).is_err());
        }
        let mut bad_trace = trace.clone();
        bad_trace[0]["sources"] = json!(["people:bing"]);
        assert!(check_arm(&row, &bad_trace, &q, &control).is_err());
        row["failed"] = json!(true);
        assert!(check_arm(&row, &trace, &q, &control).is_err());
        Ok(())
    }
}
