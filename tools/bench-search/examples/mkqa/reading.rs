//! Same-response diagnostic. A single MCP request returns the search previews
//! and zero or more focused pages. There is no second search or fetching loop.
use super::*;
use bench_search::ratings::{MentionCard, MentionSelection};
use regex::Regex;
use std::{sync::LazyLock, time::Instant};

pub(super) const MAX_TOKENS: usize = 4000;

#[derive(Deserialize)]
struct Reply {
    #[serde(flatten)]
    search: SearchResponse,
    #[serde(default)]
    pages: Vec<ReturnedPage>,
}

#[derive(Deserialize)]
struct ReturnedPage {
    url: String,
    content: String,
    focus_matched: Option<bool>,
}

// Only the explicit --keep-text file retains passages. Never add the page
// title or the final URL to the text scored for body-only discoveries.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    domain: Option<String>,
    url_sha256: String,
    focus_matched: Option<bool>,
    lines: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    intent: usize,
    lang: String,
    results: Vec<Value>,
    result_url_sha256: Vec<String>,
    pages: Vec<Body>,
    notices: Vec<Notice>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Notice {
    Degraded,
    NoneCompleted,
    NoMatches,
    Weak,
    NoPage,
    Unreadable,
    Other,
}

fn notice(message: &str) -> Notice {
    if message.starts_with("degraded providers:") {
        Notice::Degraded
    } else if message.starts_with("No provider completed.") {
        Notice::NoneCompleted
    } else if message.starts_with("no matches;") {
        Notice::NoMatches
    } else if message.starts_with("weak match (") {
        Notice::Weak
    } else if message.starts_with("fetch_top ") && message.contains(" read no pages;") {
        Notice::NoPage
    } else if message.starts_with("fetch_top: ") && message.contains(" page(s) unreadable;") {
        Notice::Unreadable
    } else {
        Notice::Other
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageScore {
    // Exact equality only. A redirect or a place's website may not be a hit URL.
    result_rank: Option<usize>,
    characters: usize,
    unfocused: bool,
    any_mention: bool,
    mention: bool,
    control: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Row {
    // A gap uses a separate marker in both files. It can only be loaded
    // through the checked resume journal, never as an ordinary tool reply.
    #[serde(skip)]
    interrupted: bool,
    intent: usize,
    lang: String,
    preview: Observation,
    pages: Vec<PageScore>,
    notices: Vec<Notice>,
    wall_ms: u64,
    response_bytes: usize,
    trace_sha256: String,
}

fn request(query: &str, fetches: usize) -> Value {
    json!({"query":query,"max_results":8,"fetch_top":fetches,"max_tokens":MAX_TOKENS})
}

fn fetches(meta: &Value) -> Result<usize> {
    let n = meta["fetches"].as_u64().context("missing read limit")?;
    ensure!(
        (1..=3).contains(&n) && meta["max_tokens"] == MAX_TOKENS,
        "invalid read budget"
    );
    Ok(n as usize)
}

// Score text a reader can see. Keep inline link labels, discard destinations,
// image syntax, HTML tags and standalone URLs. Separate paragraphs, table
// cells and reranked chunks so a name cannot span unrelated excerpts.
// This is a conservative filter for the Markdown the CLI returns.
fn lines(markdown: &str) -> Vec<String> {
    static NON_TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)!\[[^\]]*\]\([^)]*\)|\]\((?:[^()]|\([^()]*\))*\)|\]\(.*|<[^>]*>|(?:https?://|www\.)[^\s]+"
    ).unwrap()
    });
    let mut out = Vec::new();
    let mut fenced = false;
    for raw in markdown.lines() {
        let line = raw.trim();
        if line.starts_with("\x60\x60\x60") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced
            || line.is_empty()
            || line.starts_with('#')
            || line.starts_with('[') && line.contains("]:")
        {
            continue;
        }
        for cell in line.split('|') {
            let text = NON_TEXT.replace_all(cell, " ");
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.chars().any(char::is_alphanumeric) {
                out.push(text);
            }
        }
    }
    out
}

// Review the first eligible window, never the nicest looking one. A
// substantive line needs at least eight words with four outside the name.
// Report occurrence without this condition as a separate sensitivity check.
fn passage(body: &Body, names: &BTreeSet<String>) -> Option<(String, Vec<String>)> {
    if body.focus_matched == Some(false) {
        return None;
    }
    for line in &body.lines {
        if !matches_answer(line, names) {
            continue;
        }
        let chars = line.chars().collect::<Vec<_>>();
        let mut start = 0;
        loop {
            let end = (start + 600).min(chars.len());
            let piece: String = chars[start..end].iter().collect();
            let norm = tokens(&piece);
            let n = norm.split_whitespace().count();
            if n >= 8 {
                let found: Vec<_> = names
                    .iter()
                    .filter(|name| {
                        norm.contains(name.as_str()) && n >= 4 + name.split_whitespace().count()
                    })
                    .map(|s| s.trim().to_owned())
                    .collect();
                if !found.is_empty() {
                    return Some((piece, found));
                }
            }
            if end == chars.len() {
                break;
            }
            start += 440;
        }
    }
    None
}

fn score_pages(trace: &Trace, trial: &Trial<'_>) -> Vec<PageScore> {
    trace
        .pages
        .iter()
        .map(|body| PageScore {
            result_rank: trace
                .result_url_sha256
                .iter()
                .position(|v| v == &body.url_sha256)
                .map(|p| p + 1),
            characters: body.lines.iter().map(|line| line.chars().count()).sum(),
            unfocused: body.focus_matched == Some(false),
            any_mention: body
                .lines
                .iter()
                .any(|line| matches_answer(line, &trial.q.names)),
            mention: passage(body, &trial.q.names).is_some(),
            control: passage(body, &trial.other.names).is_some(),
        })
        .collect()
}

fn collect(
    raw: Option<&str>,
    trial: Trial<'_>,
    limit: usize,
    wall_ms: u64,
) -> Result<(Row, Value)> {
    let mut trace = Trace {
        intent: trial.i,
        lang: LANGS[trial.l].into(),
        results: Vec::new(),
        result_url_sha256: Vec::new(),
        pages: Vec::new(),
        notices: Vec::new(),
    };
    let parsed = raw.and_then(|s| serde_json::from_str::<Reply>(s).ok().map(|r| (s, r)));
    let preview = if let Some((text, reply)) = parsed {
        let (obs, hits) = assess_response(&reply.search, text, trial.q, trial.other)?;
        ensure!(
            !obs.reported_html_engine,
            "reported HTML search source in keyless run"
        );
        ensure!(reply.pages.len() <= limit, "too many returned pages");
        ensure!(
            !hits.is_empty() || reply.pages.is_empty(),
            "pages without results"
        );
        trace.results = hits;
        trace.notices = reply.search.warnings.iter().map(|w| notice(w)).collect();
        trace.result_url_sha256 = reply.search.results.iter().map(|h| sha(&h.url)).collect();
        for p in reply.pages {
            ensure!(
                !p.content.trim().is_empty() && !p.url.is_empty(),
                "empty returned page"
            );
            let domain = url::Url::parse(&p.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            trace.pages.push(Body {
                domain,
                url_sha256: sha(&p.url),
                focus_matched: p.focus_matched,
                lines: lines(&p.content),
            });
        }
        obs
    } else {
        Observation {
            failed: true,
            ..Default::default()
        }
    };
    let response_bytes = if preview.failed {
        0
    } else {
        raw.map_or(0, str::len)
    };
    let row = Row {
        interrupted: false,
        intent: trial.i,
        lang: LANGS[trial.l].into(),
        preview,
        pages: score_pages(&trace, &trial),
        notices: trace.notices.clone(),
        wall_ms,
        response_bytes,
        trace_sha256: sha(serde_json::to_vec(&trace)?),
    };
    Ok((row, serde_json::to_value(trace)?))
}

impl Measurement for Row {
    const METRIC: &'static str = "entity_mention_top8_with_read_v1";
    const BINARIES: &'static [&'static str] = &["bin"];

    fn interrupted(trial: Trial<'_>) -> Result<Self> {
        Ok(Row {
            interrupted: true,
            intent: trial.i,
            lang: LANGS[trial.l].into(),
            preview: Observation::default(),
            pages: vec![],
            notices: vec![],
            wall_ms: 0,
            response_bytes: 0,
            trace_sha256: String::new(),
        })
    }

    fn measure(engines: &mut [Engine], trial: Trial<'_>, meta: &Value) -> Result<(Self, Value)> {
        let n = fetches(meta)?;
        let args = request(&trial.q.query, n);
        let start = Instant::now();
        let reply = engines[0].mcp.call("web_search", args);
        let ms = start.elapsed().as_millis() as u64;
        collect(reply.as_deref().ok(), trial, n, ms)
    }

    fn check(public: &Value, trace: &Value, trial: Trial<'_>, meta: &Value) -> Result<Self> {
        let row: Self = serde_json::from_value(public.clone())?;
        let trace: Trace = serde_json::from_value(trace.clone())?;
        ensure!(
            row.intent == trial.i
                && row.lang == LANGS[trial.l]
                && trace.intent == row.intent
                && trace.lang == row.lang,
            "unexpected question or order"
        );
        ensure!(
            row.trace_sha256 == sha(serde_json::to_vec(&trace)?),
            "trace digest changed"
        );
        ensure!(
            trace.pages.len() <= fetches(meta)?
                && trace.result_url_sha256.len() == trace.results.len(),
            "wrong page or URL count"
        );
        ensure!(
            trace
                .result_url_sha256
                .iter()
                .chain(trace.pages.iter().map(|p| &p.url_sha256))
                .all(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit())),
            "invalid URL digest"
        );
        verify::check_arm(
            &public["preview"],
            &json!(trace.results),
            trial.q,
            trial.other,
        )?;
        ensure!(
            trace.notices == row.notices && row.preview.warnings == row.notices.len(),
            "warning counts changed"
        );
        ensure!(
            row.preview.count > 0 || trace.pages.is_empty(),
            "pages without results"
        );
        ensure!(
            row.preview.failed == (row.response_bytes == 0)
                && (!row.preview.failed || trace.pages.is_empty()),
            "invalid tool failure"
        );
        ensure!(
            score_pages(&trace, &trial) == row.pages,
            "page scores changed"
        );
        Ok(row)
    }

    fn summarize(rows: &[Self], meta: &Value, seed: i64) -> Value {
        let mut result = json!({"meta":meta,"all":metrics(&rows.iter().collect::<Vec<_>>(),seed),"by_language":{}});
        for lang in LANGS {
            result["by_language"][lang] = metrics(
                &rows.iter().filter(|r| r.lang == lang).collect::<Vec<_>>(),
                seed,
            );
        }
        result
    }

    fn inspect(
        args: &Args,
        cases: &[Intent],
        rows: &[Self],
        traces: &str,
        summary: &Value,
    ) -> Result<Value> {
        if args.review {
            return review(args, cases, rows, traces, summary);
        }
        let mut verified = json!({"verified_queries":rows.iter().filter(|r|!r.interrupted).count(),"selection_sha256":summary["meta"]["selection_sha256"],
            "ranks_recomputed":true,"all":summary["all"],"by_language":summary["by_language"]});
        if args.diagnostics {
            verified["diagnostics"] = diagnostics(cases, rows, traces)?;
        }
        Ok(verified)
    }
}

// Stored traces split table cells at '|', including generated chunk
// headers. Recognize only the known sequence of labeled cells. A truncated
// title or one containing extra pipes must not swallow a later body line.
fn header_len(cells: &[String]) -> Option<usize> {
    let title = cells.get(1)?.strip_prefix("Title: ")?;
    // A title can itself end in "[PDF]" just before another labeled cell.
    // The pre-filtered section text may contain unmatched '[' from links,
    // so only apply this check to the title.
    if title.ends_with(']') && title.matches(']').count() > title.matches('[').count() {
        return Some(2);
    }
    let mut next = 2;
    if let Some(date) = cells.get(next)?.strip_prefix("Date: ") {
        if date.ends_with(']') {
            return Some(3);
        }
        next += 1;
    }
    let section = cells.get(next)?.strip_prefix("Section: ")?;
    section.ends_with(']').then_some(next + 1)
}

fn remove_breadcrumbs(lines: &mut Vec<String>) -> (usize, usize) {
    let (mut removed, mut unparsed) = (0, 0);
    let mut at = 0;
    while at < lines.len() {
        if lines[at].starts_with("[Source: ") {
            if let Some(n) = header_len(&lines[at..]) {
                lines.drain(at..at + n);
                removed += 1;
                continue;
            }
            unparsed += 1;
        }
        at += 1;
    }
    (removed, unparsed)
}

fn diagnostics(cases: &[Intent], rows: &[Row], traces: &str) -> Result<Value> {
    let (mut headers, mut affected, mut unparsed) = (0, 0, 0);
    let (mut added, mut controls, mut unchanged) = (0, 0, 0);
    for (row, line) in rows.iter().zip(traces.lines()) {
        if row.interrupted {
            continue;
        }
        let mut trace: Trace = serde_json::from_str(line)?;
        let lang = LANGS
            .iter()
            .position(|&s| s == row.lang)
            .context("unknown language")?;
        let trial = Trial::new(cases, row.intent, lang)?;
        let first = |pages: &[Body]| pages.iter().find_map(|p| passage(p, &trial.q.names));
        let original = first(&trace.pages);
        for body in &mut trace.pages {
            let (removed, kept) = remove_breadcrumbs(&mut body.lines);
            unparsed += kept;
            headers += removed;
            affected += usize::from(removed > 0);
        }
        if row.preview.rank.is_none() {
            let filtered = first(&trace.pages);
            added += usize::from(filtered.is_some());
            unchanged += usize::from(filtered.is_some() && filtered == original);
        }
        controls += usize::from(
            row.preview.control_rank.is_none()
                && trace
                    .pages
                    .iter()
                    .any(|p| passage(p, &trial.other.names).is_some()),
        );
    }
    Ok(
        json!({"without_breadcrumbs":{"removed_headers":headers,"affected_pages":affected,"unparsed_headers":unparsed,
        "body_only":added,"control_body_only":controls,"same_first_body_passage":unchanged}}),
    )
}

fn metrics(rows: &[&Row], seed: i64) -> Value {
    if rows.is_empty() {
        return Value::Null;
    }
    let n = rows.len();
    let mut groups = BTreeMap::<usize, (i32, usize)>::new();
    let mut latency = Vec::new();
    let (mut preview, mut body, mut added, mut raw_added) = (0, 0, 0, 0);
    let (mut negative, mut control_added, mut first_added) = (0, 0, 0);
    let (mut pages, mut chars, mut unknown_rank, mut after_two, mut unfocused) = (0, 0, 0, 0, 0);
    let mut returned = [0usize; 4];
    let mut ranks = [0usize; 8];
    for row in rows {
        let had = row.preview.rank.is_some();
        let matched = row.pages.iter().any(|p| p.mention);
        let extra = !had && matched;
        let group = groups.entry(row.intent).or_default();
        group.0 += i32::from(extra);
        group.1 += 1;
        if row.interrupted {
            continue;
        }
        latency.push(row.wall_ms);
        preview += usize::from(had);
        body += usize::from(matched);
        added += usize::from(extra);
        raw_added += usize::from(!had && row.pages.iter().any(|p| p.any_mention));
        first_added += usize::from(!had && row.pages.first().is_some_and(|p| p.mention));
        negative += usize::from(row.preview.control_rank.is_some());
        control_added +=
            usize::from(row.preview.control_rank.is_none() && row.pages.iter().any(|p| p.control));
        returned[row.pages.len()] += 1;
        for page in &row.pages {
            pages += 1;
            chars += page.characters;
            unfocused += usize::from(page.unfocused);
            unknown_rank += usize::from(page.result_rank.is_none());
            if let Some(rank) = page.result_rank {
                ranks[rank - 1] += 1;
            }
            after_two += usize::from(page.result_rank.is_some_and(|rank| rank > 2));
        }
    }
    let warnings = |kind| rows.iter().filter(|r| r.notices.contains(&kind)).count();
    latency.sort_unstable();
    let changes = groups.into_values().collect::<Vec<_>>();
    let observed = latency.len();
    let call_ms = if observed == 0 {
        Value::Null
    } else {
        json!({"p50":latency[observed.div_ceil(2)-1],"p95":latency[(95*observed).div_ceil(100)-1]})
    };
    let mut metrics = json!({
        "n":n,"intents":changes.len(),
        "top3":rows.iter().filter(|r|r.preview.rank.is_some_and(|rank|rank<=3)).count(),
        "top8":preview,"body":body,"top8_or_body":preview+added,"body_only":added,
        "body_only_first_returned":first_added,"body_only_loose":raw_added,
        "additional_rate":added as f64/n as f64,
        "ci95_by_intent":bench_search::scoring::paired_rate_interval(&changes,seed),
        "control_top8":negative,"control_body_only":control_added,
        "empty":rows.iter().filter(|r|!r.interrupted && r.preview.count==0 && !r.preview.failed).count(),
        "tool_errors":rows.iter().filter(|r|r.preview.failed).count(),
        "with_warnings":rows.iter().filter(|r|r.preview.warnings>0).count(),
        "queries_by_warning":{
             "degraded_providers":warnings(Notice::Degraded),
             "no_provider_completed":warnings(Notice::NoneCompleted),
             "no_matches":warnings(Notice::NoMatches),
             "weak":warnings(Notice::Weak),
             "no_page":warnings(Notice::NoPage),
             "some_unreadable":warnings(Notice::Unreadable)
        },
        "results_without_page":rows.iter().filter(|r|r.preview.count>0 && r.pages.is_empty()).count(),
        "pages_returned":pages,"pages_by_exact_result_rank":ranks,"queries_by_page_count":returned,
        "pages_without_matching_url":unknown_rank,"pages_after_rank_two":after_two,
        "pages_without_focus_match":unfocused,"body_characters":chars,
        "response_bytes":rows.iter().map(|r|r.response_bytes).sum::<usize>(),
        "call_ms":call_ms
    });
    if observed < n {
        metrics["interrupted"] = json!(n - observed);
        metrics["observed"] = json!(observed);
    }
    metrics
}

// Hold the preview choice fixed. Open a body excerpt for review only on a
// new mention. This cannot tell whether a page could improve a weak preview.
fn review(
    args: &Args,
    cases: &[Intent],
    rows: &[Row],
    traces: &str,
    summary: &Value,
) -> Result<Value> {
    let mut queries = BTreeMap::new();
    for (row, line) in rows.iter().zip(traces.lines()) {
        if row.interrupted {
            ensure!(
                queries
                    .insert((row.intent, row.lang.clone()), [None, None])
                    .is_none(),
                "repeated question"
            );
            continue;
        }
        let trace: Trace = serde_json::from_str(line)?;
        let l = LANGS
            .iter()
            .position(|&s| s == row.lang)
            .context("unknown language")?;
        let q = &cases[row.intent].questions[l];
        let first = verify::first_mention(q, &row.preview, &Value::Array(trace.results), 8)?;
        let second =
            first.clone().or_else(|| {
                trace.pages.iter().find_map(|p| passage(p, &q.names)).map(
                    |(snippet, matched_names)| MentionCard {
                        query: q.query.clone(),
                        title: String::new(),
                        snippet,
                        matched_names,
                    },
                )
            });
        ensure!(
            queries
                .insert((row.intent, row.lang.clone()), [first, second])
                .is_none(),
            "repeated question"
        );
    }
    ensure!(
        queries.len() == cases.len() * LANGS.len(),
        "missing question"
    );
    let sources = ["previews", "previews_plus_pages"].map(|role| {
        json!({
            "view":role,"selection_sha256":summary["meta"]["selection_sha256"],
            "rows_sha256":summary["rows_sha256"],"private_sha256":summary["private_sha256"],
            "executable_sha256":summary["meta"]["bin_sha256"],"metric":Row::METRIC
        })
    });
    bench_search::ratings::review_mentions(
        MentionSelection::WithPages,
        sources,
        queries,
        args.seed as u64,
        args.show_text,
        &args.ratings,
    )
}

#[cfg(test)]
#[path = "reading/tests.rs"]
mod tests;
