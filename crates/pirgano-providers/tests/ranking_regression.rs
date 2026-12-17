//! Ranking regression: replays recorded general searches through the live fusion and scoring
//! and checks the mean DCG@10 against LLM grades did not drop.
//!
//! The fixture (`tests/fixtures/ranking/general.json`) holds 30 recorded searches (raw provider
//! lists) and a 0/1/2 grade for every candidate URL; rebuild it with
//! `pirgano-eval fixtures`. Replay is deterministic, so any change in the number is a
//! real change in ranking. If a change improves it, raise `FLOOR` to the new value.

use pirgano_core::config::SearchConfig;
use pirgano_providers::replay::FusionRecord;
use serde::Deserialize;
use std::collections::HashMap;

#[path = "fixtures/ranking/thresholds.rs"]
mod thresholds;
use thresholds::MEAN_DCG10_FLOOR as FLOOR;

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

/// Check every unequal-grade URL pair, including candidates outside the first
/// page. These are correlated pairs within 30 queries, not independent samples.
/// Keep the denominator fixed so a dropped URL cannot improve this measurement.
#[test]
fn full_list_pairwise_preference() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("fixtures/ranking/general.json")).unwrap();
    let cfg = SearchConfig::default();
    let (mut correct, mut total) = (0, 0);
    for mut case in fixture.cases {
        case.record.pre_limit = 512;
        case.record.max_results = 512;
        let hits = case.record.rank(&cfg.fusion_for(case.record.category));
        let positions: HashMap<_, _> = hits.iter().enumerate().map(|(i, h)| (&h.url, i)).collect();
        for (high, a) in &case.grades {
            for (low, b) in &case.grades {
                if a <= b {
                    continue;
                }
                total += 1;
                if let (Some(i), Some(j)) = (positions.get(high), positions.get(low)) {
                    correct += usize::from(i < j);
                }
            }
        }
    }
    eprintln!("Correct pair order {correct}/{total}");
    assert_eq!(
        total, 2083,
        "update pair counts only after reviewing fixture changes"
    );
    assert!(
        correct >= 1485,
        "pair ordering fell below the reviewed baseline"
    );
}
