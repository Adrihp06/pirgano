use super::*;
fn questions() -> Vec<Intent> {
    ["Núria Alba", "Paris"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| Intent {
            id: i as i64,
            entity: format!("Q{}", i + 1),
            questions: LANGS
                .iter()
                .map(|_| Question {
                    query: "Who designed it?".into(),
                    names: BTreeSet::from([tokens(name)]),
                })
                .collect(),
        })
        .collect()
}
const EVIDENCE: &str =
    "The lead designer was [Nuria Alba](https://site.test/a) according to the credits.";
fn sample(preview: bool, page: Option<&str>) -> String {
    let mut results=(0..8).map(|k|json!({"url":format!("https://example.test/{k}"),"title":"Project","snippet":"Overview"})).collect::<Vec<_>>();
    if preview {
        results[7]["snippet"] = json!("Designed by Nuria Alba");
    }
    let pages =page.map(|content|json!({"url":"https://example.test/4","content":content,"title":"Nuria Alba"})).into_iter().collect::<Vec<_>>();
    json!({"results":results,"pages":pages,"warnings":["fetch_top: partial"]}).to_string()
}
fn budget() -> Value {
    json!({"fetches":2,"max_tokens":MAX_TOKENS})
}

#[test]
fn only_a_new_body_match_gains_and_all_queries_stay_in_the_denominator() -> Result<()> {
    let cases = questions();
    let data = [
        Some(sample(false, None)),
        Some(sample(true, Some(EVIDENCE))),
        Some(sample(false, Some(EVIDENCE))),
        Some(sample(true, None)),
        None,
        Some(sample(
            false,
            Some("Another building nearby was initially designed in Paris, France."),
        )),
    ];
    let mut rows = Vec::new();
    for (l, raw) in data.iter().enumerate() {
        let (r, t) = collect(raw.as_deref(), Trial::new(&cases, 0, l)?, 2, l as u64)?;
        let verified = Row::check(&json!(r), &t, Trial::new(&cases, 0, l)?, &budget())?;
        assert!(!json!(r).to_string().contains("Nuria"));
        assert!(!t.to_string().contains("https://"));
        rows.push(verified);
    }
    let res = Row::summarize(&rows, &budget(), 290);
    let all = &res["all"];
    assert_eq!(all["n"], 6);
    assert_eq!(all["tool_errors"], 1);
    assert_eq!(all["top3"], 0);
    assert_eq!(all["top8"], 2);
    assert_eq!(all["body"], 2);
    assert_eq!(all["body_only"], 1);
    assert_eq!(all["top8_or_body"], 3);
    assert_eq!(all["control_body_only"], 1);
    assert_eq!(all["pages_after_rank_two"], 3);
    assert_eq!(all["results_without_page"], 2);
    assert_eq!(all["queries_by_page_count"], json!([3, 3, 0, 0]));
    assert_eq!(all["call_ms"], json!({"p50":2,"p95":5}));
    assert_eq!(res["by_language"]["fr"]["body_only"], 1);
    Ok(())
}

#[test]
fn headers_cannot_supply_a_new_passage_in_the_diagnostic() -> Result<()> {
    let cases = questions();
    let header = "[Source: example.test | Title: This building was first designed by Nuria Alba in 1990 | Date: 2020-06-01 | Section: People]";
    let mut rows = vec![];
    let mut traces = String::new();
    for (l, text) in [
        header.to_owned(),
        format!("{header}\n{header}\n{EVIDENCE}"),
        EVIDENCE.to_owned(),
    ]
    .iter()
    .enumerate()
    {
        let (row, trace) = collect(
            Some(&sample(false, Some(text))),
            Trial::new(&cases, 0, l)?,
            2,
            1,
        )?;
        assert!(row.pages[0].mention);
        rows.push(row);
        traces.push_str(&trace.to_string());
        traces.push('\n');
    }
    let d = diagnostics(&cases, &rows, &traces)?;
    assert_eq!(
        d["without_breadcrumbs"],
        json!({"removed_headers":3, "affected_pages":2,"unparsed_headers":0,
        "body_only":2,"control_body_only":0,"same_first_body_passage":1})
    );
    let mut bracketed = lines(
        "[Source: example.test | Title: Report [PDF] | Date: 2026-03-04 | Section: Detail [5]]\nActual body [2]\n[Source: example.test | Title: Report [PDF]]\nKeep this\n[Source: example.test | Title: News | Section: A [heading](https://a.example/)]",
    );
    assert_eq!(remove_breadcrumbs(&mut bracketed), (3, 0));
    assert_eq!(bracketed, ["Actual body [2]", "Keep this"]);
    let mut unclosed =
        lines("[Source: example.test | Title: Incomplete\nBe careful.\nTitle: ordinary prose [2]");
    let original = unclosed.clone();
    assert_eq!(remove_breadcrumbs(&mut unclosed), (0, 1));
    let mut url =
        lines("[Source: example.test | Title: https://example.test/x]\nKeep this sentence [2]");
    let saved = url.clone();
    assert_eq!(remove_breadcrumbs(&mut url), (0, 1));
    assert_eq!(url, saved);
    assert_eq!(unclosed, original);
    Ok(())
}

#[test]
fn destinations_and_cross_line_matches_do_not_count() -> Result<()> {
    for line in [
        "The architect was [not mentioned](https://example.test/wiki/Nuria_Alba) in this long and detailed account.",
        "The answer is shown at https://example.test/wiki/Nuria_Alba in the project archive.",
        "The gallery shows ![Nuria Alba](/images/12.jpg) here and many other pictures.",
        "Nuria\n\n---\n\nAlba is the person that led the project years later.",
        "Nuria | Alba is the person that led the project years later.",
        "# Designer Nuria Alba at the start of the building project",
        "In the beginning this role was played by Nuria Albatross, an artist.",
        "[Nuria Alba](./person)",
        "Nuria Alba",
        "~~~\nThe text here is source code by Nuria Alba in a script.\n~~~",
    ] {
        let (r, _) = collect(
            Some(&sample(false, Some(line))),
            Trial::new(&questions(), 0, 1)?,
            2,
            2,
        )?;
        assert!(!r.pages[0].mention, "{line}");
    }
    // A conventional Markdown label inside a real sentence is visible.
    let (r, _) = collect(
        Some(&sample(false, Some(EVIDENCE))),
        Trial::new(&questions(), 0, 1)?,
        2,
        1,
    )?;
    assert!(r.pages[0].mention);
    Ok(())
}

#[test]
fn returned_pages_obey_limits_and_disabled_sources_abort() -> Result<()> {
    assert_eq!(
        request("example", 2),
        json!({"query":"example","max_results":8,"fetch_top":2,"max_tokens":4000})
    );
    let mut sample: Value = serde_json::from_str(&sample(false, Some(EVIDENCE)))?;
    sample["pages"][0]["focus_matched"] = json!(false);
    sample["pages"][0]["url"] = json!("https://elsewhere.test/redirected");
    sample["pages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"url":"https://example.test/2","content":EVIDENCE}));
    let run = |value: &Value, n| {
        collect(
            Some(&value.to_string()),
            Trial::new(&questions(), 0, 2)?,
            n,
            3,
        )
    };
    assert!(run(&sample, 1).is_err());
    let (row, trace) = run(&sample, 2)?;
    assert_eq!(row.pages.len(), 2);
    assert!(row.pages[0].any_mention);
    assert!(!row.pages[0].mention);
    assert_eq!(row.pages[0].result_rank, None);
    assert_eq!(row.pages[1].result_rank, Some(3));
    assert_eq!(trace["pages"][0]["domain"], "elsewhere.test");
    let s = metrics(&[&row], 290);
    assert_eq!(s["body_only_first_returned"], 0);
    assert_eq!(s["body_only"], 1);
    assert_eq!(s["pages_without_matching_url"], 1);
    sample["results"][0]["sources"] = json!(["people:bing"]);
    assert!(run(&sample, 2).is_err());
    Ok(())
}

#[test]
fn warnings_and_malformed_replies_have_distinct_denominators() -> Result<()> {
    let mut sample: Value = serde_json::from_str(&sample(false, None))?;
    sample["warnings"] = json!([
        "degraded providers: wikipedia; coverage may be partial",
        "weak match (0.32)",
        "fetch_top 2 read no pages; call web_fetch on result URLs"
    ]);
    let cases = questions();
    let (empty, _) = collect(Some(&sample.to_string()), Trial::new(&cases, 0, 0)?, 2, 2)?;
    let (failed, _) = collect(Some("not a JSON reply"), Trial::new(&cases, 0, 1)?, 2, 3)?;
    let s = metrics(&[&empty, &failed], 1);
    assert_eq!(s["tool_errors"], 1);
    assert_eq!(s["with_warnings"], 1);
    assert_eq!(s["results_without_page"], 1);
    assert_eq!(s["queries_by_warning"]["no_page"], 1);
    assert_eq!(s["queries_by_warning"]["degraded_providers"], 1);
    assert_eq!(s["queries_by_warning"]["weak"], 1);
    assert_eq!(s["queries_by_warning"]["some_unreadable"], 0);
    Ok(())
}

#[test]
fn private_trace_and_score_edits_are_rejected() -> Result<()> {
    let cases = questions();
    let (row, mut trace) = collect(
        Some(&sample(false, Some(EVIDENCE))),
        Trial::new(&cases, 0, 0)?,
        2,
        2,
    )?;
    let check =
        |public: &Value, t: &Value| Row::check(public, t, Trial::new(&cases, 0, 0)?, &budget());
    let mut value = json!(row);
    assert!(check(&value, &trace).is_ok());
    value["pages"][0]["mention"] = json!(false);
    assert!(check(&value, &trace).is_err());
    trace["pages"][0]["lines"] = json!(["Unrelated text"]);
    assert!(check(&json!(row), &trace).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn one_search_per_question_with_replay_resume_and_blind_review() -> Result<()> {
    use std::{os::unix::fs::PermissionsExt, path::Path};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let executable = root.join("probe");
    let probe = r#"#!/bin/sh
set -eu
[ "$PIRGANO_KEYLESS" = 1 ] && [ "$PIRGANO_ENABLE_WEB_ENGINES" = 0 ] && [ "$1" = mcp ] || exit 1
while IFS= read -r line;do
 id=$(printf '%s\n' "$line" | sed -n 's/.*"id": \([0-9][0-9]*\).*/\1/p')
 case "$line" in
 *'"method": "initialize"'*|*'"method": "tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id" ;;
 *'"method": "notifications/initialized"'*) ;;
 *'"method": "tools/call"'*)
   case "$line" in *'"name": "web_search"'*) ;; *) exit 2;; esac
   for flag in '"fetch_top": 2' '"max_results": 8' '"max_tokens": 4000';do
  case "$line" in *"$flag"*) ;; *) exit 3;; esac
   done
   printf '%s\n' "$line" >> "$0.calls"
   printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":%s}]}}\n' "$id" 'RESPONSE';;
 *) exit 4;;
 esac
done
"#;
    fs::write(
        &executable,
        probe.replace(
            "RESPONSE",
            &json!(sample(false, Some(EVIDENCE))).to_string(),
        ),
    )?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let base_args = || {
        Args::try_parse_from([
            "mkqa",
            "unused",
            "--read-top",
            "2",
            "--pause-ms",
            "0",
            "--intents",
            "2",
        ])
    };
    let inputs = || {
        let mut cases = questions();
        for c in &mut cases {
            for (l, q) in c.questions.iter_mut().enumerate() {
                q.query = format!("Design {} {l}", c.id);
            }
        }
        cases
    };
    let collect_into = |dest: &Path, source: Option<&Path>| -> Result<()> {
        let mut args = base_args()?;
        args.bin = Some(executable.clone());
        args.out = Some(dest.to_owned());
        args.keep_text = true;
        args.live = true;
        args.resume_from = source.map(Path::to_owned);
        let mut meta = budget();
        meta["pause_ms"] = json!(0);
        run::<Row>(args, inputs(), meta)
    };
    let original = root.join("initial");
    collect_into(&original, None)?;
    let calls = || {
        fs::read_to_string(root.join("probe.calls"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(calls(), 12);
    let verify_run =
        |dest: &Path, args: &Args| verify::recording::<Row>(dest, &inputs(), &budget(), args);
    let verified = verify_run(&original, &base_args()?)?;
    assert_eq!(verified["verified_queries"], 12);
    assert_eq!(verified["all"]["top8"], 0);
    assert_eq!(verified["all"]["body_only"], 6);
    assert_eq!(verified["all"]["control_body_only"], 6);
    let diagnostics = Args::try_parse_from([
        "mkqa",
        "unused",
        "--read-top",
        "2",
        "--verify",
        "offline",
        "--diagnostics",
        "--pause-ms",
        "0",
        "--intents",
        "2",
    ])?;
    let rechecked = verify_run(&original, &diagnostics)?;
    assert_eq!(rechecked["all"], verified["all"]);
    let without = &rechecked["diagnostics"]["without_breadcrumbs"];
    assert_eq!(without["same_first_body_passage"], 6);
    assert_eq!(without["control_body_only"], 6);
    assert!(!rechecked.to_string().contains("Nuria"));
    let mut args = base_args()?;
    args.review = true;
    let hidden = verify_run(&original, &args)?;
    assert_eq!(hidden["queries"], 12);
    assert_eq!(hidden["unique_excerpts"], 6);
    assert_eq!(hidden["selection"], "first_top8_mention_then_page");
    assert!(!hidden.to_string().contains("Nuria"));
    args.show_text = true;
    let shown = verify_run(&original, &args)?;
    assert_eq!(hidden["packet_sha256"], shown["packet_sha256"]);
    assert!(shown.to_string().contains("Nuria"));
    assert!(!shown.to_string().contains("site.test"));
    args.show_text = false;
    for name in ["a", "b"] {
        let path = root.join(name);
        let ratings = (1..=6)
            .map(|id| json!({"id":id,"rating":"full"}))
            .collect::<Vec<_>>();
        fs::write(
            &path,
            json!({"packet_sha256":hidden["packet_sha256"],"ratings":ratings}).to_string(),
        )?;
        args.ratings.push(path);
    }
    let scored = verify_run(&original, &args)?;
    assert_eq!(scored["unanimous_full"]["by_run"], json!([0, 6]));
    assert_eq!(
        scored["by_reviewer_and_run"][0][0]["no_matching_passage"],
        12
    );
    assert_eq!(calls(), 12);
    let partial = root.join("partial");
    fs::create_dir(&partial)?;
    fs::copy(original.join("meta.json"), partial.join("meta.json"))?;
    for file in ["rows.jsonl", "private.jsonl"] {
        let prefix = fs::read_to_string(original.join(file))?
            .lines()
            .take(7)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(partial.join(file), prefix + "\n")?;
    }
    let resumed = root.join("continued");
    collect_into(&resumed, Some(&partial))?;
    assert_eq!(verify_run(&resumed, &base_args()?)?["all"]["body_only"], 6);
    assert!(collect_into(&root.join("duplicate"), Some(&partial)).is_err());
    assert_eq!(calls(), 17);
    let interrupted = root.join("interrupted");
    fs::create_dir(&interrupted)?;
    for file in ["rows.jsonl", "private.jsonl", "meta.json"] {
        fs::copy(partial.join(file), interrupted.join(file))?;
    }
    fs::write(interrupted.join("in-flight"), "8\n")?;
    let dest = root.join("recovered");
    assert!(collect_into(&dest, Some(&interrupted)).is_err());
    assert!(!dest.exists());
    let recover = |source: &Path, out: &Path| -> Result<()> {
        let mut resume = base_args()?;
        resume.live = true;
        resume.keep_text = true;
        resume.out = Some(out.to_owned());
        resume.bin = Some(executable.clone());
        resume.skip_interrupted = true;
        resume.resume_from = Some(source.to_owned());
        let mut meta = budget();
        meta["pause_ms"] = json!(0);
        run::<Row>(resume, inputs(), meta)
    };
    recover(&interrupted, &dest)?;
    assert_eq!(calls(), 21);
    let log = fs::read_to_string(root.join("probe.calls"))?;
    let requests = log
        .lines()
        .map(|line| {
            let value: Value = serde_json::from_str(line).unwrap();
            value["params"]["arguments"]["query"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    // Positions 9..12 only, with their original query text and order.
    assert_eq!(&requests[17..], &requests[8..12]);
    let checked = verify_run(&dest, &base_args()?)?;
    assert_eq!(checked["verified_queries"], 11);
    assert_eq!(checked["all"]["n"], 12);
    assert_eq!(checked["all"]["interrupted"], 1);
    let diagnostic = verify_run(&dest, &diagnostics)?;
    assert_eq!(
        diagnostic["diagnostics"]["without_breadcrumbs"]["body_only"],
        checked["all"]["body_only"]
    );
    let mut review = base_args()?;
    review.review = true;
    assert_eq!(verify_run(&dest, &review)?["queries"], 12);
    assert_eq!(fs::read_to_string(interrupted.join("in-flight"))?, "8\n");
    for file in ["rows.jsonl", "private.jsonl", "meta.json"] {
        assert_eq!(
            fs::read(interrupted.join(file))?,
            fs::read(partial.join(file))?
        );
    }
    assert!(recover(&interrupted, &root.join("duplicate-gap")).is_err());
    assert_eq!(calls(), 21);
    // A later restart keeps the existing omission. Losing the very last
    // call still permits an auditable summary without sending a new search.
    for last_pending in [false, true] {
        let after_gap = root.join(format!("second-stop-{last_pending}"));
        let finished = root.join(format!("finished-{last_pending}"));
        fs::create_dir(&after_gap)?;
        fs::copy(dest.join("meta.json"), after_gap.join("meta.json"))?;
        for file in ["rows.jsonl", "private.jsonl"] {
            let log = fs::read_to_string(dest.join(file))?;
            let prefix: String = log.split_inclusive('\n').take(11).collect();
            fs::write(after_gap.join(file), prefix)?;
        }
        let calls_before = calls();
        if last_pending {
            fs::write(after_gap.join("in-flight"), "12\n")?;
            recover(&after_gap, &finished)?;
        } else {
            collect_into(&finished, Some(&after_gap))?;
        }
        let omitted = 1 + usize::from(last_pending);
        let summary = verify_run(&finished, &base_args()?)?;
        assert_eq!(summary["all"]["n"], 12);
        assert_eq!(summary["all"]["interrupted"], omitted);
        assert_eq!(summary["verified_queries"], 12 - omitted);
        assert_eq!(calls() - calls_before, usize::from(!last_pending));
    }
    Ok(())
}

#[test]
fn an_interrupted_single_call_can_only_be_omitted_at_its_bound_position() -> Result<()> {
    let cases = questions();
    let order = [(0, 0), (0, 1), (0, 2)];
    let at = |n: usize| Trial::new(&cases, order[n].0, order[n].1);
    let (row, trace) = collect(Some(&sample(false, Some(EVIDENCE))), at(0)?, 2, 125)?;
    let log = format!("{}\n", serde_json::to_string(&row)?);
    let private = format!("{trace}\n");
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let mut protocol = budget();
    protocol["keep_text"] = json!(true);
    let mut meta = protocol.clone();
    meta["experiment_sha256"] = json!(sha("collector"));
    meta["started"] = json!("2026-01-01");
    fs::write(dir.join("meta.json"), meta.to_string())?;
    fs::write(dir.join("rows.jsonl"), &log)?;
    fs::write(dir.join("private.jsonl"), &private)?;
    let saved = |skip| verify::checkpoint::<Row>(dir, &cases, &protocol, &order, skip);
    assert!(saved(false).is_ok());
    assert!(saved(true).is_err());
    for bad in ["", "1\n", "3\n", "02\n", "2\n3\n"] {
        fs::write(dir.join("in-flight"), bad)?;
        assert!(saved(true).is_err());
    }
    fs::write(dir.join("in-flight"), "2\n")?;
    assert!(saved(false).is_err());
    assert_eq!(saved(true)?.rows.len(), 1);
    fs::remove_file(dir.join("in-flight"))?;
    let gap = at(1)?.gap();
    fs::write(dir.join("rows.jsonl"), format!("{log}{gap}\n"))?;
    fs::write(dir.join("private.jsonl"), format!("{private}{gap}\n"))?;
    assert!(saved(false).is_err());
    meta["resumes"] = json!([{"after_pairs":1,"skipped_in_flight":2,
        "rows_sha256":sha(&log),"private_sha256":sha(&private),
        "started":"2026-01-02","experiment_sha256":sha("collector2")}]);
    fs::write(dir.join("meta.json"), meta.to_string())?;
    let checked = saved(false)?;
    assert!(checked.rows[1].interrupted);
    let metrics = Row::summarize(&checked.rows, &meta, 290);
    let all = &metrics["all"];
    assert_eq!(all["n"], 2);
    assert_eq!(all["interrupted"], 1);
    assert_eq!(all["observed"], 1);
    assert_eq!(all["tool_errors"], 0);
    assert_eq!(all["empty"], 0);
    assert_eq!(all["call_ms"]["p50"], 125);
    assert_eq!(all["additional_rate"], 0.5);
    assert_eq!(all["queries_by_page_count"], json!([0, 1, 0, 0]));
    let only_gap = Row::summarize(&checked.rows[1..], &meta, 290);
    assert!(only_gap["all"]["call_ms"].is_null());
    let wrong = at(2)?.gap();
    fs::write(dir.join("private.jsonl"), format!("{private}{wrong}\n"))?;
    assert!(saved(false).is_err());
    fs::write(dir.join("private.jsonl"), format!("{private}{gap}\n"))?;
    meta["resumes"][0]["skipped_in_flight"] = json!(1);
    fs::write(dir.join("meta.json"), meta.to_string())?;
    assert!(saved(false).is_err());
    Ok(())
}
