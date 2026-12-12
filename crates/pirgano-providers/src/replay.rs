//! Offline replay of the fusion step, for tuning ranking without network noise.
//!
//! With `PIRGANO_RECORD_DIR` set, every search writes one JSON `FusionRecord` there: the raw ranked
//! lists every provider returned (rescue passes included) plus the request fields the ranking
//! reads. `pirgano replay` loads those files and re-runs `rank`, the same fusion and post-filters
//! the live search uses, under the current config, so a change to RRF `k`, provider weights or the
//! scoring can be compared on identical inputs. Later steps that change hits without reordering
//! them (fetch_top, verbosity trimming, agent hints) are not replayed.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pirgano_core::config::Fusion;
use pirgano_core::{Freshness, GeoNear, SearchCategory, SearchHit};
use serde::{Deserialize, Serialize};

use crate::providers::RawHit;

/// Environment variable naming the directory that search records are written to.
pub const RECORD_DIR_ENV: &str = "PIRGANO_RECORD_DIR";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FusionRecord {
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

    /// Writes the record to `dir` as `<unix ms>-<query slug>.json`. Errors are logged, never
    /// returned: recording must not fail a search.
    pub fn save_to(&self, dir: &Path) {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let slug = slug(self.queries.first().map(String::as_str).unwrap_or("query"));
        let path: PathBuf = dir.join(format!("{ms}-{slug}.json"));
        let result = std::fs::create_dir_all(dir).and_then(|_| {
            let json = serde_json::to_vec(self).map_err(std::io::Error::other)?;
            std::fs::write(&path, json)
        });
        if let Err(e) = result {
            tracing::warn!(path = %path.display(), error = %e, "could not write search record");
        }
    }
}

/// The record directory from the environment, if set and not empty.
pub fn record_dir_from_env() -> Option<PathBuf> {
    std::env::var_os(RECORD_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn slug(query: &str) -> String {
    let s: String = query
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    s.chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> FusionRecord {
        let hit =
            |u: &str, t: &str| RawHit::simple(u.to_string(), t.to_string(), String::new(), None);
        FusionRecord {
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
    fn save_writes_a_loadable_file() {
        let dir = std::env::temp_dir().join(format!("pirgano-replay-test-{}", std::process::id()));
        record().save_to(&dir);
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(
            file.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-aqueduct-of-segovia.json")
        );
        assert_eq!(FusionRecord::load(&file).unwrap().batches.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
