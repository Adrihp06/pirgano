//! Check concrete search invariants before comparing the full, ordered hit digests.
use super::{Runner, V, hash, json};
use anyhow::{Context, Result, ensure};

const INPUT: &[u8] = include_bytes!("../fixtures/search.json");

fn check(expected: &V, actual: &V) -> Result<V> {
    let expected = expected.as_array().context("missing expected hits")?;
    let hits = actual.as_array().context("missing hits")?;
    ensure!(hits.len() == expected.len(), "unexpected number of hits");
    for (i, (target, hit)) in expected.iter().zip(hits).enumerate() {
        ensure!(target["canonical_url"].is_string(), "missing expected URL");
        for (field, value) in target.as_object().context("invalid expected hit")? {
            // An expected subobject is exact. A stray phone/address from another
            // branch must fail even when the expected address is still present.
            ensure!(
                hit.get(field) == Some(value),
                "unexpected {field} at rank {}",
                i + 1
            );
        }
        ensure!(
            hit["sources"].as_array().is_some_and(|s| !s.is_empty())
                && hit["score"].is_number()
                && hit["entity_match"]
                    .as_f64()
                    .is_some_and(|v| (0.0..=1.0).contains(&v)),
            "missing ranking metadata at rank {}",
            i + 1
        );
    }
    Ok(json!({"count": hits.len(), "all_hits":hash(serde_json::to_vec(hits)?)}))
}

pub fn run(runner: &Runner, report: &mut V) -> Result<()> {
    let cases: Vec<V> = serde_json::from_slice(INPUT)?;
    report["inputs"]["search"] = json!(hash(INPUT));
    for (case, row) in cases.iter().zip(runner.replay(&cases, true)?) {
        let id = format!("search/{}", case["name"].as_str().context("missing name")?);
        ensure!(report["cases"].get(&id).is_none(), "duplicate scenario");
        report["cases"][&id] = check(&case["expected"], &row["top"]).with_context(|| id.clone())?;
    }
    Ok(())
}

#[test]
fn requires_attribution_and_does_not_merge_branches() {
    let expected = json!([{"canonical_url":"https://branch.test/","place":{"address":"Pier"}}]);
    let mut actual = expected.clone();
    actual[0]["score"] = json!(0.9);
    actual[0]["entity_match"] = json!(0.8);
    assert!(check(&expected, &actual).is_err());
    actual[0]["sources"] = json!(["atlas"]);
    assert!(check(&expected, &actual).is_ok());
    actual[0]["place"]["phone"] = json!("elsewhere");
    assert!(check(&expected, &actual).is_err());
}
