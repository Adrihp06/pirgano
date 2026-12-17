//! Match each recorded provider batch to exactly one benchmark query.
use crate::Args;
use anyhow::{Context, Result, ensure};
use bench_search::{
    agents::{provider_records, read_capture},
    dataset::{self, Query},
    model::Hit,
};
use pirgano_core::{Freshness, SearchCategory};
use pirgano_providers::replay::FusionRecord;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::Path,
};

pub type Previews = HashMap<String, Vec<Hit>>;

pub struct Inputs {
    pub records: BTreeMap<String, FusionRecord>,
    pub questions: HashMap<String, Query>,
    pub source: Value,
    pub previews: Option<Previews>,
}

fn capture(path: &Path) -> Result<(Vec<Query>, Value, Previews)> {
    let c = read_capture(path)?;
    let m = &c.meta;
    ensure!(
        m["provider_inputs"]
            .get("missing_after_search_error")
            .is_none(),
        "some searches failed without provider records, cannot replay this run"
    );
    ensure!(
        m["record_providers"] == true
            && m["top_k"] == 8
            && m["pirgano_keyless"] == true
            && m["harness_retries"] == 0,
        "use a keyless agents run with --record-providers and --top-k 8"
    );
    let summary: Value = serde_json::from_slice(&fs::read(path.join("summary.json"))?)?;
    let audit = &summary["evidence_audit"];
    ensure!(
        audit["rows_sha256"] == c.rows_sha256 && audit["meta_sha256"] == c.meta_sha256,
        "summary, rows and metadata do not match"
    );
    if m["duckduckgo_only"] == true {
        use sha2::{Digest, Sha256};
        let preset = include_bytes!("../../../examples/duckduckgo-wait.toml");
        ensure!(
            m["web_engines"] == true
                && m["html_preset_sha256"] == format!("{:x}", Sha256::digest(preset)),
            "unknown DuckDuckGo preset"
        );
    }
    let mut selected = Vec::new();
    let mut previews = HashMap::new();
    for row in &c.rows {
        if row["engine"] == "pirgano" {
            let id = row["qid"].as_str().context("missing query ID")?;
            selected.push(c.queries.get(id).context("unknown query ID")?.clone());
            let hits = serde_json::from_value(row["results"].clone())
                .map_err(|_| anyhow::anyhow!("invalid captured results for {id}"))?;
            previews.insert(id.to_owned(), hits);
        }
    }
    ensure!(
        !selected.is_empty() && m["queries"] == selected.len(),
        "expected one Pírgano row per question"
    );
    Ok((selected, c.meta, previews))
}

fn checked_record(bytes: &[u8]) -> Result<FusionRecord> {
    let r: FusionRecord =
        serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("invalid fusion record"))?;
    // Only the ordinary agent protocol can be compared here. In particular
    // old records have no timestamp, so never apply a moving recency cutoff.
    ensure!(
        r.queries.len() == 1
            && r.category == SearchCategory::Auto
            && r.freshness == Freshness::Any
            && r.max_results == 8
            && r.pre_limit == 8
            && r.near.is_none()
            && r.place_type.is_none()
            && r.allow_domains.is_empty()
            && r.deny_domains.is_empty()
            && r.max_per_domain.is_none()
            && r.min_entity_match.is_none()
            && !r.require_dated
            && r.town_names.is_empty(),
        "expected a single unfiltered, eight-result auto search"
    );
    Ok(r)
}

pub fn load(args: &Args) -> Result<Inputs> {
    let mut dirs = args.directories.clone();
    let (pool, expected, metadata, previews) = if let Some(n) = args.raw_count {
        let suite = dataset::suite(args.multilingual);
        ensure!(
            n > 0 && n <= suite.queries.len(),
            "raw count outside this suite"
        );
        (suite.queries, n, None, None)
    } else {
        ensure!(
            dirs.len() == 1,
            "provide one run directory, or --raw-count N for bare provider directories"
        );
        let (pool, m, previews) = capture(&dirs[0])?;
        dirs[0].push("providers");
        let n = pool.len();
        (pool, n, Some(m), Some(previews))
    };
    let questions: HashMap<_, _> = pool.into_iter().map(|q| (q.id.clone(), q)).collect();
    let ids: HashMap<_, _> = questions
        .values()
        .map(|q| (q.query.as_str(), &q.id))
        .collect();
    ensure!(ids.len() == questions.len(), "ambiguous benchmark queries");
    let mut records = BTreeMap::new();
    let mut manifests = Vec::new();
    for dir in dirs {
        let measured = provider_records(&dir, |bytes| {
            let r = checked_record(bytes)?;
            let id = ids
                .get(r.queries[0].as_str())
                .context("provider query outside the selected suite")?;
            ensure!(
                records.insert((*id).clone(), r).is_none(),
                "duplicate provider record"
            );
            Ok(())
        })?;
        ensure!(measured["count"] != 0, "empty provider directory");
        if let Some(m) = &metadata {
            ensure!(
                m["provider_inputs"] == measured,
                "provider records differ from the collection fingerprint"
            );
        }
        manifests.push(measured);
    }
    ensure!(
        records.len() == expected,
        "expected {expected} unique records, found {}",
        records.len()
    );
    let source = if let Some(m) = metadata {
        json!({"mode":"recorded","records":manifests,"collector_sha256":m["collector_sha256"],
               "capture_bin_sha256":m["pirgano_executable_sha256"],"manifest_recovered":m["provider_manifest_recovered"]==true,"html_preset_sha256":m["html_preset_sha256"],
               "web_engines":m["web_engines"],"duckduckgo_only":m["duckduckgo_only"],
               "pause_s":m["pause_s"],"set_hash":m["set_hash"],"selection_sha256":m["selection_sha256"]})
    } else {
        json!({"mode":"raw","records":manifests,"capture_settings_verified":false})
    };
    Ok(Inputs {
        records,
        questions,
        source,
        previews,
    })
}
