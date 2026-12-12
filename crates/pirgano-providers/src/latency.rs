//! In-memory latency helpers: request coalescing and learned wait preferences. Nothing persists.

use pirgano_core::SearchResponse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::OnceCell;

type Cell = OnceCell<SearchResponse>;

/// Identical searches running at the same time share one execution. If the caller running it
/// is cancelled, a waiting one takes over (`OnceCell`).
#[derive(Default)]
pub(crate) struct Coalescer(Mutex<HashMap<String, Weak<Cell>>>);

impl Coalescer {
    pub(crate) fn join(&self, key: &str) -> Arc<Cell> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // A finished answer is never reused here: that is the search cache's job.
        if let Some(cell) = map.get(key).and_then(Weak::upgrade)
            && !cell.initialized()
        {
            return cell;
        }
        map.retain(|_, w| w.strong_count() > 0);
        let cell = Arc::new(Cell::new());
        map.insert(key.to_string(), Arc::downgrade(&cell));
        cell
    }
}

/// Consecutive empty or timed-out answers before a provider is no longer waited for.
const UNPRODUCTIVE_AFTER: u32 = 20;
/// Every n-th such search waits for it anyway, so it can recover.
const PROBE_EVERY: u32 = 10;

/// Per (category, language, provider): which providers keep bringing nothing. They are still
/// queried; the search only stops waiting for them once everyone else has answered.
#[derive(Default)]
pub(crate) struct Productivity(Mutex<HashMap<(String, String), (u32, u32)>>);

impl Productivity {
    pub(crate) fn record(&self, scope: &str, provider: &str, productive: bool) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (scope.to_string(), provider.to_string());
        // Language is caller-supplied. Keep the table bounded in long-running HTTP servers.
        if productive {
            map.remove(&key);
            return;
        }
        if map.len() >= 4096 && !map.contains_key(&key) {
            return;
        }
        let entry = map.entry(key).or_default();
        entry.0 = entry.0.saturating_add(1);
    }

    pub(crate) fn skip_wait(&self, scope: &str, providers: &[String]) -> HashSet<String> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let unique: HashSet<&String> = providers.iter().collect();
        unique
            .into_iter()
            .filter(|p| {
                map.get_mut(&(scope.to_string(), (*p).clone()))
                    .is_some_and(|(empties, uses)| {
                        if *empties < UNPRODUCTIVE_AFTER {
                            return false;
                        }
                        *uses = uses.wrapping_add(1);
                        !uses.is_multiple_of(PROBE_EVERY)
                    })
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unproductive_providers_are_scoped_probed_and_recover() {
        let p = Productivity::default();
        let names = vec!["slow".to_string()];
        for _ in 0..UNPRODUCTIVE_AFTER {
            p.record("Tech|ja", "slow", false);
        }
        assert!(p.skip_wait("Tech|en", &names).is_empty());
        let skipped = (0..PROBE_EVERY)
            .filter(|_| !p.skip_wait("Tech|ja", &names).is_empty())
            .count();
        assert_eq!(skipped as u32, PROBE_EVERY - 1);
        p.record("Tech|ja", "slow", true);
        assert!(p.skip_wait("Tech|ja", &names).is_empty());
    }
}
