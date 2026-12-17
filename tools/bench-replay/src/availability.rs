//! Observations belong to scheduled providers. In a pool the contributing
//! batch may identify a particular engine, but failures usually do not.
use anyhow::{Result, ensure};
use pirgano_providers::replay::FusionRecord;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Availability {
    exact: usize,
    observed: usize,
    statuses: BTreeMap<&'static str, usize>,
    failures: BTreeMap<&'static str, usize>,
}

impl Availability {
    pub(super) fn observe(&mut self, r: &FusionRecord, name: &str) -> bool {
        let exact = r.batches.iter().any(|(s, _)| s == name);
        let nonempty = r
            .batches
            .iter()
            .any(|(s, hits)| s == name && !hits.is_empty());
        self.exact += usize::from(exact);
        let provider = name.split_once(':').map_or(name, |(p, _)| p);
        let mut matching = r.observations.iter().filter(|o| o.provider == provider);
        let status = if let Some(o) = matching.next() {
            self.observed += 1;
            // Do not copy arbitrary strings from untrusted records into reports.
            if matching.next().is_some() {
                "multiple_observations"
            } else {
                if let Some(f) = &o.failure {
                    let failure = match f.as_str() {
                        "timeout" => "timeout",
                        "rate_limited" => "rate_limited",
                        "blocked" => "blocked",
                        "server" => "server",
                        "request" => "request",
                        "parse" => "parse",
                        "transport" => "transport",
                        _ => "other",
                    };
                    *self.failures.entry(failure).or_default() += 1;
                }
                match o.status.as_str() {
                    "ok" if o.hits == 0 => "ok_empty",
                    "ok" => "ok_with_hits",
                    "error" => "error",
                    "timeout" => "timeout",
                    "partial" => "partial",
                    "paced" => "paced",
                    "circuit_open" => "circuit_open",
                    "late" => "late",
                    "robots_disallowed" => "robots_disallowed",
                    _ => "other",
                }
            }
        } else {
            "unknown"
        };
        *self.statuses.entry(status).or_default() += 1;
        nonempty
    }

    pub(super) fn summary(
        &self,
        name: &str,
        source: &Value,
        contributions: usize,
    ) -> Result<Value> {
        let only = source["duckduckgo_only"] == true && name == "web_engines:duckduckgo";
        let parent = name.split_once(':').map(|(p, _)| p);
        // A failed DuckDuckGo-only query can have a bare web_engines batch
        // and no sub-engine list at all. Mixed pools cannot support that inference.
        ensure!(
            self.exact > 0 || (only && self.observed > 0),
            "no batch with that exact name in the recording"
        );
        let diagnosis = if contributions == 0 {
            "no_nonempty_provider_batches"
        } else {
            "nonempty_batches_available"
        };
        Ok(json!({
            "diagnosis":diagnosis, "queries_with_exact_batch":self.exact,
            "observation_provider":parent.unwrap_or(name),
            "pooled_observations":parent.is_some() && !only, "observed_queries":self.observed,
            "statuses":self.statuses, "failure_categories":self.failures
        }))
    }
}
