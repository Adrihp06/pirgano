//! Change exactly one provider input while keeping the query, ranker and all
//! other candidates fixed. No collection client, credential or HTTP handling.
mod availability;
mod input;
use anyhow::{Context, Result, ensure};
use bench_search::{
    audit_evidence, dataset::Query, engines::parse_pirgano, model::Hit,
    scoring::paired_rate_interval, text::coverage,
};
use clap::Parser;
use pirgano_core::{SearchHit, config::SearchConfig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// An agents run with --record-providers, or raw directories with --raw-count.
    #[arg(required = true)]
    directories: Vec<PathBuf>,
    /// Remove exactly this batch name, keeping all other batches in order.
    #[arg(long, default_value = "web_engines:duckduckgo")]
    without: String,
    /// Bare-record mode only. Require exactly N unique questions, across all inputs.
    #[arg(long)]
    raw_count: Option<usize>,
    /// Use the six-language suite for bare provider records.
    #[arg(long, requires = "raw_count")]
    multilingual: bool,
    /// Seed for 10,000 paired resamples of whole intents.
    #[arg(long, default_value_t = 290)]
    seed: i64,
}

#[derive(Default, Debug, PartialEq)]
struct View {
    results: usize,
    pattern: bool,
    first: bool,
    contextual_rank: Option<usize>,
    listed: bool,
    top_url: Option<String>,
    selected_url: Option<String>,
}

// Reproduce the lite search view. The default CLI replay prints a raw prefix.
// As in MCP, place and social metadata suppress query-focused trimming.
fn preview(hit: &SearchHit, query: &str) -> String {
    let focus = if hit.place.is_some() || hit.social.is_some() {
        ""
    } else {
        query
    };
    pirgano_providers::excerpt(&hit.snippet, focus, 300)
}

// Match both layers of projection. Lite MCP emits only a subset of place
// metadata, and the agent folds its visible fields into the scored snippet.
fn project(hits: &[SearchHit], query: &str) -> Result<Vec<Hit>> {
    let mut output = Vec::new();
    for h in hits {
        let mut row = json!({
            "title":h.title, "url":h.url, "snippet":preview(h, query),
            "published_at":h.published_at.map(|d| d.to_rfc3339())
        });
        if let Some(p) = &h.place
            && (p.website.is_some()
                || p.opening_hours.is_some()
                || p.phone.is_some()
                || p.address.is_some())
        {
            // Keep the emitted f32's decimal spelling across the JSON boundary.
            let entity: Value = serde_json::from_str(&serde_json::to_string(&h.entity_match)?)?;
            let mut fields = json!({"entity_match":entity, "distance_km":p.distance_km,
                "website":p.website, "opening_hours":p.opening_hours, "phone":p.phone, "address":p.address});
            fields
                .as_object_mut()
                .unwrap()
                .retain(|_, value| !value.is_null());
            row["place"] = fields;
        }
        output.push(row);
    }
    parse_pirgano(&json!({"results":output}).to_string())
        .map_err(|_| anyhow::anyhow!("could not reconstruct the agent view"))
}

fn score(
    hits: Vec<SearchHit>,
    q: &Query,
    queries: &HashMap<String, Query>,
    expected: Option<&Vec<Hit>>,
) -> Result<View> {
    let visible = project(&hits, &q.query)?;
    if let Some(recorded) = expected {
        ensure!(
            *recorded == visible,
            "full replay did not reproduce the agent previews for {}",
            q.id
        );
    }
    let mut view = View {
        results: hits.len(),
        top_url: hits.first().map(|h| h.canonical_url.clone()),
        ..View::default()
    };
    let mut selected = None;
    let mut rows = Vec::new();
    for (i, hit) in visible.iter().enumerate() {
        let snippet = &hit.snippet;
        if selected.is_none() && coverage(&q.evidence, &format!("{}\n{snippet}", hit.title)) == 1.0
        {
            selected = Some(i);
        }
        // A singleton with no proof tests exactly this result, even if an
        // earlier preview would already have stopped the original agent.
        rows.push(
            json!({"qid":q.id,"engine":"replay","evidence_at":null,"fetched":[],
             "results":[{"title":hit.title,"snippet":snippet,"url":hit.url}]}),
        );
    }
    view.pattern = selected.is_some();
    let audit = audit_evidence(&rows, queries);
    let cases = audit["cases"]
        .as_array()
        .context("missing evidence cases")?;
    ensure!(cases.len() == hits.len(), "missing evidence rule");
    for (i, c) in cases.iter().enumerate() {
        if c["status"] == "candidate" {
            if view.contextual_rank.is_none() {
                view.contextual_rank = Some(i + 1);
                view.selected_url = Some(hits[i].canonical_url.clone());
            }
            view.first |= selected == Some(i);
            view.listed |= c["listed_domain"] == true;
        }
    }
    Ok(view)
}

struct Pair {
    intent: i64,
    contributed: bool,
    without: View,
    with: View,
}

fn paired(rows: &[Pair], seed: i64, signal: fn(&View) -> bool) -> Value {
    let mut counts = [[0_usize; 2]; 2];
    let mut groups = BTreeMap::<i64, (i32, usize)>::new();
    for p in rows {
        let left = signal(&p.without);
        let right = signal(&p.with);
        counts[usize::from(left)][usize::from(right)] += 1;
        let g = groups.entry(p.intent).or_default();
        g.0 += i32::from(right) - i32::from(left);
        g.1 += 1;
    }
    let [[neither, gained], [lost, both]] = counts;
    let interval = (groups.len() >= 2)
        .then(|| paired_rate_interval(&groups.into_values().collect::<Vec<_>>(), seed))
        .flatten();
    json!({"without":lost+both,"with":gained+both,"gained":gained,"lost":lost,"both":both,"neither":neither,
        "delta":(gained as f64-lost as f64)/rows.len() as f64,"ci95_by_intent":interval})
}

fn run(args: &Args) -> Result<Value> {
    let name = &args.without;
    ensure!(
        !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_-.".contains(&b)),
        "use an exact provider or provider:engine name"
    );
    let input::Inputs {
        records,
        questions,
        source,
        previews,
    } = input::load(args)?;
    let search = SearchConfig::default();
    let audit = audit_evidence(&[], &questions);
    let mut pairs = Vec::new();
    let mut availability = availability::Availability::default();
    for (id, mut record) in records {
        let q = &questions[&id];
        let fusion = search.fusion_for(record.category);
        let with = score(
            record.rank(&fusion),
            q,
            &questions,
            previews.as_ref().map(|p| &p[&id]),
        )?;
        let contributed = availability.observe(&record, name);
        record.batches.retain(|(s, _)| s != name);
        let without = score(record.rank(&fusion), q, &questions, None)?;
        ensure!(
            contributed || without == with,
            "unexpected difference without provider hits"
        );
        pairs.push(Pair {
            intent: q.intent,
            contributed,
            without,
            with,
        });
    }
    let seed = args.seed;
    let groups = pairs
        .iter()
        .map(|r| r.intent)
        .collect::<std::collections::BTreeSet<_>>();
    let contributing = pairs.iter().filter(|p| p.contributed).count();
    let health = availability.summary(name, &source, contributing)?;
    let binary = Sha256::digest(fs::read(std::env::current_exe()?)?);
    Ok(json!({
        "protocol":"fixed_batches_preview_v1","source":source,"removed_provider":name,
        "replay_sha256":format!("{binary:x}"),"scorer_sha256":audit["scorer_sha256"],
        "rules_sha256":audit["rules_sha256"],"audit_version":audit["version"],
        "queries":pairs.len(),"intents":groups.len(),"seed":seed,"primary":"any_context_top8",
        "queries_with_provider_hits":contributing,
        "availability":health,"reproduced_previews":previews.as_ref().map(HashMap::len),
        "interpretation":"fixed_inputs_only_no_page_reads", "informative":contributing > 0,
        "top_url_changed":pairs.iter().filter(|p|p.without.top_url!=p.with.top_url).count(),
        "both_but_different_context_url":pairs.iter().filter(|p|p.without.selected_url.is_some()&&p.with.selected_url.is_some()&&p.without.selected_url!=p.with.selected_url).count(),
        "any_context_top8":paired(&pairs,seed,|v|v.contextual_rank.is_some()),
        "any_context_top3":paired(&pairs,seed,|v|v.contextual_rank.is_some_and(|k|k<=3)),
        "any_listed_top8":paired(&pairs,seed,|v|v.listed),
        "first_selected":paired(&pairs,seed,|v|v.first),
        "historical_pattern":paired(&pairs,seed,|v|v.pattern),
        "empty":paired(&pairs,seed,|v|v.results==0)
    }))
}

fn main() -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&run(&Args::parse())?)?);
    Ok(())
}

#[cfg(test)]
mod tests;
