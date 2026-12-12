//! Ranking regression: replays recorded general searches through the live fusion and scoring
//! and checks the mean DCG@10 against LLM grades did not drop.
//!
//! The fixture (`tests/fixtures/ranking/general.json`) holds 30 recorded searches (raw provider
//! lists) and a 0/1/2 grade for every candidate URL; rebuild it with
//! `scripts/make_ranking_fixtures.py`. Replay is deterministic, so any change in the number is a
//! real change in ranking. If a change improves it, raise `FLOOR` to the new value.

use pirgano_core::config::SearchConfig;
use pirgano_providers::replay::FusionRecord;
use serde::Deserialize;
use std::collections::HashMap;

/// Mean DCG@10 of the current ranking on the fixture is 4.610 (2026-12-11); the ranking before
/// the general score (`general_rank`) scored 4.459 on the same cases.
const FLOOR: f64 = 4.60;

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    record: FusionRecord,
    grades: HashMap<String, u8>,
}

fn dcg10(urls: &[String], grades: &HashMap<String, u8>) -> f64 {
    urls.iter()
        .take(10)
        .enumerate()
        .map(|(i, u)| f64::from(*grades.get(u).unwrap_or(&0)) / ((i + 2) as f64).log2())
        .sum()
}

#[test]
fn general_ranking_does_not_regress() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/ranking/general.json"))
        .expect("fixture parses");
    let cfg = SearchConfig::default();
    let mut total = 0.0;
    let mut worst: Vec<(f64, String)> = Vec::new();
    for case in &fixture.cases {
        let hits = case.record.rank(&cfg.fusion_for(case.record.category));
        let urls: Vec<String> = hits.into_iter().map(|h| h.url).collect();
        let d = dcg10(&urls, &case.grades);
        total += d;
        worst.push((d, case.record.queries[0].clone()));
    }
    let mean = total / fixture.cases.len() as f64;
    worst.sort_by(|a, b| a.0.total_cmp(&b.0));
    eprintln!(
        "general ranking DCG@10 = {mean:.3} over {} cases; lowest: {:?}",
        fixture.cases.len(),
        &worst[..3]
    );
    assert!(
        mean >= FLOOR,
        "general ranking DCG@10 dropped to {mean:.3} (floor {FLOOR}); lowest: {:?}",
        &worst[..3]
    );
}
