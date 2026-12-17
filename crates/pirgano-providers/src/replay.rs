//! Offline replay of the fusion step, for tuning ranking without network noise.
//!
//! With `PIRGANO_RECORD_DIR` set, searches outside scoped discovery can write JSON
//! `FusionRecord` files. Treat the directory as private. It contains queries and the raw ranked
//! lists every provider returned (rescue passes included) plus the request fields the ranking
//! reads. `pirgano replay` loads those files and re-runs `rank`, the same fusion and post-filters
//! the live search uses, under the current config, so a change to RRF `k`, provider weights or the
//! scoring can be compared on identical inputs. Later steps that change hits without reordering
//! them (fetch_top, verbosity trimming, agent hints) are not replayed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use pirgano_core::config::Fusion;
use pirgano_core::{Freshness, GeoNear, SearchCategory, SearchHit};
use serde::{Deserialize, Serialize};

use crate::providers::RawHit;

/// Environment variable naming the directory that search records are written to.
pub const RECORD_DIR_ENV: &str = "PIRGANO_RECORD_DIR";

/// Non-ranking data for interpreting a missing batch. In particular do not
/// persist provider error messages, which can contain request URLs or keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub provider: String,
    pub status: String,
    pub hits: usize,
    pub latency_ms: u64,
    /// Coarse failure category from a fixed vocabulary. Never save raw errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl From<&pirgano_core::ProviderStat> for Observation {
    fn from(stat: &pirgano_core::ProviderStat) -> Self {
        Self {
            provider: stat.provider.clone(),
            status: stat.status.clone(),
            hits: stat.hits,
            latency_ms: stat.latency_ms,
            failure: stat.error.as_deref().map(|message| {
                let message = message.to_ascii_lowercase();
                let category = if stat.status == "timeout"
                    || message.contains("timed out")
                    || message.contains("timeout")
                {
                    "timeout"
                } else if message.contains("http 429") || message.contains("rate_limited") {
                    "rate_limited"
                } else if message.contains("http 403") || message.contains("http 202") {
                    "blocked"
                } else if message.contains("http 5") {
                    "server"
                } else if message.contains("http 4") {
                    "request"
                } else if message.contains("decode") || message.contains("parse") {
                    "parse"
                } else if message.contains("connect") || message.contains("sending request") {
                    "transport"
                } else {
                    "other"
                };
                category.to_owned()
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FusionRecord {
    /// Clock used by the recency score. Older captures used the replay clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub queries: Vec<String>,
    pub category: SearchCategory,
    pub near: Option<GeoNear>,
    #[serde(default)]
    pub place_type: Option<String>,
    #[serde(default)]
    pub allow_domains: Vec<String>,
    #[serde(default)]
    pub deny_domains: Vec<String>,
    pub pre_limit: usize,
    pub max_results: usize,
    #[serde(default)]
    pub freshness: Freshness,
    pub max_per_domain: Option<usize>,
    pub min_entity_match: Option<f32>,
    #[serde(default)]
    pub require_dated: bool,
    #[serde(default)]
    pub town_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<Observation>,
    /// `(source, ranked hits)` in arrival order; source is `provider` or `provider:engine`.
    pub batches: Vec<(String, Vec<RawHit>)>,
}

impl FusionRecord {
    /// Fusion plus the ranking post-filters, exactly as the live search applies them.
    pub fn rank(&self, fusion: &Fusion) -> Vec<SearchHit> {
        crate::engine::rank_batches(self, fusion)
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(std::io::Error::other)
    }

    /// Recording is opt-in. Write privately and only expose complete JSON to replay readers.
    pub fn save_to(&self, dir: &Path) {
        if let Err(e) = self.write_record(dir) {
            tracing::warn!(error = %e, "could not write search record");
        }
    }

    fn write_record(&self, dir: &Path) -> std::io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut builder = std::fs::DirBuilder::new();
        let mut options = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            builder.mode(0o700);
            options.mode(0o600);
        }
        builder.recursive(true).create(dir)?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{stamp}-{}-{id}.json", std::process::id()));
        let tmp = path.with_extension("tmp");
        let mut file = options.write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
            file.write_all(&bytes)?;
            drop(file);
            std::fs::rename(&tmp, &path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }
}

/// The record directory from the environment, if set and not empty.
pub fn record_dir_from_env() -> Option<PathBuf> {
    std::env::var_os(RECORD_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> FusionRecord {
        let hit =
            |u: &str, t: &str| RawHit::simple(u.to_string(), t.to_string(), String::new(), None);
        FusionRecord {
            ranked_at: None,
            place_type: None,
            queries: vec!["aqueduct of segovia".into()],
            category: SearchCategory::General,
            near: None,
            allow_domains: vec![],
            deny_domains: vec![],
            pre_limit: 10,
            max_results: 10,
            freshness: Freshness::Any,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            town_names: vec![],
            observations: vec![],
            batches: vec![
                (
                    "wikipedia".into(),
                    vec![hit(
                        "https://en.wikipedia.org/wiki/Aqueduct_of_Segovia",
                        "Aqueduct of Segovia",
                    )],
                ),
                (
                    "ourrs".into(),
                    vec![
                        hit(
                            "https://example.com/segovia-aqueduct",
                            "Segovia aqueduct guide",
                        ),
                        hit(
                            "https://en.wikipedia.org/wiki/Aqueduct_of_Segovia",
                            "Aqueduct of Segovia",
                        ),
                    ],
                ),
            ],
        }
    }

    #[test]
    fn record_round_trips_and_ranks_like_the_fusion() {
        let rec = record();
        let json = serde_json::to_string(&rec).unwrap();
        let back: FusionRecord = serde_json::from_str(&json).unwrap();
        let hits = back.rank(&Fusion::default());
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].url,
            "https://en.wikipedia.org/wiki/Aqueduct_of_Segovia"
        );
        assert_eq!(
            hits[0].sources.len(),
            2,
            "both providers credited after the round trip"
        );
    }

    #[test]
    fn observations_never_capture_private_diagnostics() {
        let stat = pirgano_core::ProviderStat {
            provider: "example".into(),
            status: "error".into(),
            hits: 0,
            latency_ms: 10,
            error: Some("GET https://example.test/PRIVATE HTTP 429".into()),
            served_by: vec![],
        };
        let observed = serde_json::to_string(&Observation::from(&stat)).unwrap();
        assert!(observed.contains("rate_limited"));
        assert!(!observed.contains("PRIVATE"));
    }

    #[test]
    fn replay_uses_capture_time_for_freshness_and_accepts_legacy_records() {
        let mut rec = record();
        let legacy = serde_json::to_value(&rec).unwrap();
        assert!(legacy.get("ranked_at").is_none());
        let old: FusionRecord = serde_json::from_value(legacy).unwrap();
        assert!(old.ranked_at.is_none());
        let clock = "2021-01-03T00:00:00Z"
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        rec.freshness = Freshness::Week;
        rec.ranked_at = Some(clock);
        rec.batches.truncate(1);
        let batch = &mut rec.batches[0].1;
        batch[0].published_at = Some(clock - chrono::Duration::days(60));
        let mut recent = batch[0].clone();
        recent.published_at = Some(clock - chrono::Duration::days(1));
        recent.url.push_str("_recent");
        batch.push(recent);
        let restored: FusionRecord =
            serde_json::from_value(serde_json::to_value(rec).unwrap()).unwrap();
        let hits = restored.rank(&Fusion::default());
        assert_eq!(hits.len(), 2);
        assert!(hits[0].url.ends_with("_recent"));
        assert!(hits[0].score > 5.0 * hits[1].score);
    }

    #[test]
    fn save_writes_a_loadable_file() {
        let dir = std::env::temp_dir().join(format!("pirgano-replay-test-{}", std::process::id()));
        let rec = record();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| rec.write_record(&dir).unwrap());
            }
        });
        let entries = std::fs::read_dir(&dir)
            .unwrap()
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(entries.len(), 8);
        for entry in &entries {
            let name = entry.file_name();
            assert!(name.to_str().unwrap().ends_with(".json"));
            assert!(!name.to_str().unwrap().contains("aqueduct"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o077, 0);
            }
        }
        let file = entries[0].path();
        assert_eq!(FusionRecord::load(&file).unwrap().batches.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
