//! Rotate mode: one `web_engines` provider that spreads searches over the enabled engines.
//!
//! Each search uses only the engine pool of its category (`[providers.web_engines.pools]`), starts
//! at that pool's round-robin cursor and walks the pool's engines in order. Engines in
//! cooldown or skipped by pacing do not count as an attempt, since no request was made. A failing
//! engine (block, pacing skip, transport error) falls over to the next one, up to `max_attempts`
//! real attempts. Searching stops once `fanout` engines have answered.

use super::{ALL_ENGINES, Engine, WebEngineProvider, dedupe};
use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use krill_core::config::{SEARCH_CATEGORIES, WebEnginesConfig};
use krill_core::{Freshness, KrillError, Result, SearchCategory};
use reqwest::Client;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tracing::debug;

/// Outcome of one rotated search.
#[derive(Debug, Clone, Default)]
pub struct Rotation {
    /// Engines that answered, in attempt order.
    pub served: Vec<&'static str>,
    pub hits: Vec<RawHit>,
    /// Engines that were skipped or failed, with the reason.
    pub reasons: Vec<(&'static str, String)>,
}

/// Reason reported when a member skipped a call because of its minimum request interval.
pub(crate) const PACING_SKIP: &str = "skipped by pacing";

/// Start index for this search. Advances the shared cursor by `step` so the next search starts
/// where this one's window ended.
pub(crate) fn next_start(cursor: &AtomicUsize, n: usize, step: usize) -> usize {
    cursor.fetch_add(step, Ordering::Relaxed) % n.max(1)
}

/// Core rotation loop, free of I/O: `attempt(i)` performs the real search for engine `i`.
pub(crate) async fn run_rotation<F, Fut>(
    names: &[&'static str],
    start: usize,
    cooling: &[bool],
    fanout: usize,
    max_attempts: usize,
    attempt: F,
) -> std::result::Result<Rotation, Vec<(&'static str, String)>>
where
    F: Fn(usize) -> Fut,
    Fut: Future<Output = std::result::Result<Vec<RawHit>, String>>,
{
    let n = names.len();
    let mut out = Rotation::default();
    let mut attempts = 0usize;
    for k in 0..n {
        if out.served.len() >= fanout || attempts >= max_attempts {
            break;
        }
        let i = (start + k) % n;
        if cooling[i] {
            out.reasons.push((names[i], "cooldown active".to_string()));
            continue;
        }
        match attempt(i).await {
            Ok(hits) => {
                attempts += 1;
                out.served.push(names[i]);
                out.hits.extend(hits);
            }
            // Pacing skips happen before any request, so they leave the attempt budget alone.
            Err(msg) if msg == PACING_SKIP => out.reasons.push((names[i], msg)),
            Err(msg) => {
                attempts += 1;
                out.reasons.push((names[i], msg));
            }
        }
    }
    if out.served.is_empty() {
        Err(out.reasons)
    } else {
        out.hits = dedupe(out.hits);
        Ok(out)
    }
}

pub(crate) fn format_reasons(reasons: &[(&str, String)]) -> String {
    if reasons.is_empty() {
        return "no engine available in this category's pool".to_string();
    }
    let parts: Vec<String> = reasons
        .iter()
        .map(|(name, why)| format!("{name}: {why}"))
        .collect();
    format!("all engines failed: {}", parts.join("; "))
}

/// Turns a provider error into a short reason. Pacing skips are reworded so the aggregated message
/// cannot be mistaken for a single provider's `paced:` status by the engine.
fn reason_text(err: KrillError) -> String {
    let msg = match err {
        KrillError::Provider { message, .. } => message,
        other => other.to_string(),
    };
    if msg.starts_with("paced:") {
        PACING_SKIP.to_string()
    } else {
        msg
    }
}

/// One category's engines (indices into the rotator's members) and its own round-robin cursor.
struct Pool {
    category: SearchCategory,
    members: Vec<usize>,
    names: Vec<&'static str>,
    cursor: AtomicUsize,
}

pub struct WebEnginesRotator {
    members: Vec<WebEngineProvider>,
    pools: Vec<Pool>,
    fanout: usize,
    max_attempts: usize,
}

impl WebEnginesRotator {
    /// `cfg` supplies the per-category pools; engines missing from `members` are dropped from them.
    pub(crate) fn new(members: Vec<WebEngineProvider>, cfg: &WebEnginesConfig) -> Self {
        let pools = SEARCH_CATEGORIES
            .into_iter()
            .map(|category| {
                let (members_idx, names): (Vec<usize>, Vec<&'static str>) = cfg
                    .pool(category)
                    .into_iter()
                    .filter_map(|name| {
                        members
                            .iter()
                            .position(|m| m.engine_name() == name)
                            .map(|i| (i, name))
                    })
                    .unzip();
                Pool {
                    category,
                    members: members_idx,
                    names,
                    cursor: AtomicUsize::new(0),
                }
            })
            .collect();
        Self {
            members,
            pools,
            fanout: cfg.fanout,
            max_attempts: cfg.max_attempts,
        }
    }

    /// Engines that may answer a `category` search, in rotation order.
    pub fn pool_names(&self, category: SearchCategory) -> &[&'static str] {
        self.pools
            .iter()
            .find(|p| p.category == category)
            .map(|p| p.names.as_slice())
            .unwrap_or(&[])
    }

    /// One rotated search over the query category's pool, reporting which engines served it.
    pub async fn search_with_report(
        &self,
        q: &ProviderQuery,
    ) -> std::result::Result<Rotation, Vec<(&'static str, String)>> {
        let Some(pool) = self.pools.iter().find(|p| p.category == q.category) else {
            return Err(Vec::new());
        };
        let n = pool.members.len();
        if n == 0 {
            return Err(Vec::new());
        }
        let fanout = self.fanout.clamp(1, n);
        let start = next_start(&pool.cursor, n, fanout);
        let cooling: Vec<bool> = pool
            .members
            .iter()
            .map(|&i| self.members[i].is_cooling())
            .collect();
        let attempt = |k: usize| {
            let member = &self.members[pool.members[k]];
            async move { member.search(q).await.map_err(reason_text) }
        };
        run_rotation(
            &pool.names,
            start,
            &cooling,
            fanout,
            self.max_attempts.max(1),
            attempt,
        )
        .await
    }
}

#[async_trait]
impl SearchProvider for WebEnginesRotator {
    fn name(&self) -> &'static str {
        "web_engines"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        match self.search_with_report(q).await {
            Ok(mut rotation) => {
                debug!(served_by = ?rotation.served, failed = rotation.reasons.len(), "web engines answered");
                rotation.hits.truncate(q.limit.max(1));
                Ok(rotation.hits)
            }
            Err(reasons) => Err(KrillError::Provider {
                provider: "web_engines".into(),
                message: format_reasons(&reasons),
            }),
        }
    }
}

/// One step of `krill engines test rotate`.
#[derive(Debug, Clone)]
pub struct RotateStep {
    pub search: usize,
    pub served: Vec<&'static str>,
    pub hits: usize,
    pub first_urls: Vec<String>,
    pub failures: Vec<(&'static str, String)>,
    pub latency_ms: u128,
}

/// Runs `searches` consecutive rotated searches over the `category` pool of `cfg`, with every
/// engine enabled (the config enable flags are ignored, the pools and intervals are not). Waits
/// `pause` between searches to stay polite. Returns the pool used and the steps.
pub async fn probe_rotation(
    cfg: &WebEnginesConfig,
    query: &str,
    lang: &str,
    category: SearchCategory,
    searches: usize,
    pause: Duration,
) -> std::result::Result<(Vec<&'static str>, Vec<RotateStep>), String> {
    let mut cfg = cfg.clone();
    for e in ALL_ENGINES {
        set_enabled(&mut cfg, e.name());
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let members: Vec<WebEngineProvider> = ALL_ENGINES
        .iter()
        .filter_map(|e: &Engine| {
            let ec = cfg.engine(e.name())?;
            Some(WebEngineProvider::new(
                *e,
                client.clone(),
                ec.min_interval_ms,
                Duration::from_secs(ec.cooldown_secs.unwrap_or(cfg.cooldown_secs)),
            ))
        })
        .collect();
    let rotator = WebEnginesRotator::new(members, &cfg);
    let pool = rotator.pool_names(category).to_vec();
    let pq = ProviderQuery {
        query: query.to_string(),
        lang: lang.to_string(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category,
        near: None,
        limit: 10,
    };

    let mut steps = Vec::with_capacity(searches);
    for search in 1..=searches {
        if search > 1 {
            tokio::time::sleep(pause).await;
        }
        let started = Instant::now();
        let result = rotator.search_with_report(&pq).await;
        let latency_ms = started.elapsed().as_millis();
        let step = match result {
            Ok(r) => RotateStep {
                search,
                served: r.served,
                hits: r.hits.len(),
                first_urls: r.hits.iter().take(3).map(|h| h.url.clone()).collect(),
                failures: r.reasons,
                latency_ms,
            },
            Err(reasons) => RotateStep {
                search,
                served: Vec::new(),
                hits: 0,
                first_urls: Vec::new(),
                failures: reasons,
                latency_ms,
            },
        };
        steps.push(step);
    }
    Ok((pool, steps))
}

fn set_enabled(cfg: &mut WebEnginesConfig, name: &str) {
    let ec = match name {
        "duckduckgo" => &mut cfg.duckduckgo,
        "bing" => &mut cfg.bing,
        "mwmbl" => &mut cfg.mwmbl,
        "seznam" => &mut cfg.seznam,
        "rightdao" => &mut cfg.rightdao,
        _ => return,
    };
    ec.enabled = true;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const NAMES: [&str; 5] = ["duckduckgo", "bing", "mwmbl", "seznam", "rightdao"];

    fn hit(url: &str) -> RawHit {
        RawHit::simple(url.into(), "t".into(), String::new(), None)
    }

    #[test]
    fn rotation_order_advances_across_calls() {
        let cursor = AtomicUsize::new(0);
        let starts: Vec<usize> = (0..6).map(|_| next_start(&cursor, 5, 1)).collect();
        assert_eq!(starts, vec![0, 1, 2, 3, 4, 0]);
    }

    #[test]
    fn each_search_serves_the_next_engine_in_turn() {
        let cursor = AtomicUsize::new(0);
        let cooling = [false; 5];
        let mut served = Vec::new();
        for _ in 0..6 {
            let start = next_start(&cursor, 5, 1);
            let r = futures::executor::block_on(run_rotation(&NAMES, start, &cooling, 1, 3, |i| async move {
                Ok(vec![hit(&format!("https://e{i}.example/"))])
            }))
            .unwrap();
            served.push(r.served[0]);
        }
        assert_eq!(served, vec!["duckduckgo", "bing", "mwmbl", "seznam", "rightdao", "duckduckgo"]);
    }

    #[test]
    fn cooling_engine_is_skipped_without_an_attempt() {
        let cooling = [true, false, false, false, false];
        let calls = RefCell::new(Vec::new());
        let r = futures::executor::block_on(run_rotation(&NAMES, 0, &cooling, 1, 3, |i| {
            calls.borrow_mut().push(i);
            async move { Ok(vec![hit("https://ok.example/")]) }
        }))
        .unwrap();
        assert_eq!(r.served, vec!["bing"]);
        assert_eq!(*calls.borrow(), vec![1]);
        assert_eq!(r.reasons, vec![("duckduckgo", "cooldown active".to_string())]);
    }

    #[test]
    fn pacing_skip_does_not_consume_an_attempt() {
        let cooling = [false; 5];
        let calls = RefCell::new(Vec::new());
        // Two paced engines, then a block, then success: with max_attempts = 2 the paced ones
        // must not use up the budget, so the fourth engine still gets its turn.
        let r = futures::executor::block_on(run_rotation(&NAMES, 0, &cooling, 1, 2, |i| {
            calls.borrow_mut().push(i);
            async move {
                match i {
                    0 | 1 => Err(PACING_SKIP.to_string()),
                    2 => Err("blocked HTTP 403".to_string()),
                    _ => Ok(vec![hit("https://seznam-ok.example/")]),
                }
            }
        }))
        .unwrap();
        assert_eq!(*calls.borrow(), vec![0, 1, 2, 3]);
        assert_eq!(r.served, vec!["seznam"]);
        assert_eq!(r.reasons.len(), 3);
    }

    #[test]
    fn falls_over_to_next_engine_on_block() {
        let cooling = [false; 5];
        let r = futures::executor::block_on(run_rotation(&NAMES, 0, &cooling, 1, 3, |i| async move {
            if i == 0 {
                Err("blocked HTTP 403".to_string())
            } else {
                Ok(vec![hit("https://bing-ok.example/")])
            }
        }))
        .unwrap();
        assert_eq!(r.served, vec!["bing"]);
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.reasons, vec![("duckduckgo", "blocked HTTP 403".to_string())]);
    }

    #[test]
    fn respects_max_attempts() {
        let cooling = [false; 5];
        let calls = RefCell::new(0usize);
        let err = futures::executor::block_on(run_rotation(&NAMES, 0, &cooling, 1, 2, |_| {
            *calls.borrow_mut() += 1;
            async { Err("rate_limited HTTP 429".to_string()) }
        }))
        .unwrap_err();
        assert_eq!(*calls.borrow(), 2);
        assert_eq!(err.len(), 2);
    }

    #[test]
    fn all_failures_list_every_reason() {
        let cooling = [false, true, false, false, false];
        let err = futures::executor::block_on(run_rotation(&NAMES, 0, &cooling, 1, 3, |i| async move {
            Err(match i {
                0 => "rate_limited HTTP 429".to_string(),
                _ => "HTTP 500".to_string(),
            })
        }))
        .unwrap_err();
        let msg = format_reasons(&err);
        assert!(msg.starts_with("all engines failed: "), "{msg}");
        assert!(msg.contains("duckduckgo: rate_limited HTTP 429"), "{msg}");
        assert!(msg.contains("bing: cooldown active"), "{msg}");
        assert!(msg.contains("mwmbl: HTTP 500"), "{msg}");
        assert!(!msg.contains("paced:"));
    }

    #[test]
    fn fanout_collects_from_two_engines() {
        let cooling = [false; 5];
        let r = futures::executor::block_on(run_rotation(&NAMES, 3, &cooling, 2, 5, |i| async move {
            Ok(vec![hit(&format!("https://e{i}.example/"))])
        }))
        .unwrap();
        assert_eq!(r.served, vec!["seznam", "rightdao"]);
        assert_eq!(r.hits.len(), 2);
    }

    #[test]
    fn pacing_skips_are_reworded() {
        let e = KrillError::Provider {
            provider: "bing".into(),
            message: "paced: skipped non-blocking to preserve latency".into(),
        };
        assert_eq!(reason_text(e), "skipped by pacing");
    }

    fn rotator(cfg: &WebEnginesConfig) -> WebEnginesRotator {
        let client = Client::new();
        let members = ALL_ENGINES
            .iter()
            .filter(|e| cfg.engine(e.name()).is_some_and(|c| c.enabled))
            .map(|e| WebEngineProvider::new(*e, client.clone(), 1_000, Duration::from_secs(600)))
            .collect();
        WebEnginesRotator::new(members, cfg)
    }

    fn pq(category: SearchCategory) -> ProviderQuery {
        ProviderQuery {
            query: "Setenil de las Bodegas".into(),
            lang: "es".into(),
            lang_explicit: false,
            freshness: Freshness::Any,
            category,
            near: None,
            limit: 10,
        }
    }

    #[test]
    fn pools_follow_the_category() {
        let r = rotator(&WebEnginesConfig::default());
        assert_eq!(r.pool_names(SearchCategory::Travel), ["duckduckgo", "bing", "rightdao"]);
        assert_eq!(r.pool_names(SearchCategory::Places), ["duckduckgo", "bing", "rightdao"]);
        assert_eq!(r.pool_names(SearchCategory::Tech), ["duckduckgo", "mwmbl", "bing", "rightdao"]);
        assert_eq!(r.pool_names(SearchCategory::General), ["duckduckgo", "bing", "rightdao", "mwmbl"]);
        // Seznam is off by default, so not even `all` has it.
        assert_eq!(r.pool_names(SearchCategory::All), ["duckduckgo", "bing", "mwmbl", "rightdao"]);

        let mut cfg = WebEnginesConfig::default();
        cfg.seznam.enabled = true;
        cfg.pools.travel = Some(vec!["rightdao".into(), "nope".into(), "bing".into()]);
        let r = rotator(&cfg);
        assert_eq!(r.pool_names(SearchCategory::Travel), ["rightdao", "bing"]);
        assert!(r.pool_names(SearchCategory::General).contains(&"seznam"));
        assert!(!r.pool_names(SearchCategory::Tech).contains(&"seznam"));
    }

    #[test]
    fn rotation_stays_within_the_pool_with_its_own_cursor() {
        // Every engine is cooling, so no request is made; the reasons show which engines the
        // search walked, in which order.
        let r = rotator(&WebEnginesConfig::default());
        for m in &r.members {
            m.enter_cooldown();
        }
        let walked = |category| -> Vec<&'static str> {
            futures::executor::block_on(r.search_with_report(&pq(category)))
                .unwrap_err()
                .into_iter()
                .map(|(name, why)| {
                    assert_eq!(why, "cooldown active");
                    name
                })
                .collect()
        };
        assert_eq!(walked(SearchCategory::Travel), ["duckduckgo", "bing", "rightdao"]);
        assert_eq!(walked(SearchCategory::Travel), ["bing", "rightdao", "duckduckgo"]);
        // Tech has its own cursor: a travel search did not move it.
        assert_eq!(walked(SearchCategory::Tech), ["duckduckgo", "mwmbl", "bing", "rightdao"]);
        assert_eq!(walked(SearchCategory::Travel), ["rightdao", "duckduckgo", "bing"]);
        assert_eq!(walked(SearchCategory::Travel), ["duckduckgo", "bing", "rightdao"]);
    }

    #[test]
    fn served_engines_cycle_within_the_travel_pool() {
        let r = rotator(&WebEnginesConfig::default());
        let pool = r.pools.iter().find(|p| p.category == SearchCategory::Travel).unwrap();
        let cooling = vec![false; pool.names.len()];
        let mut served = Vec::new();
        for _ in 0..4 {
            let start = next_start(&pool.cursor, pool.names.len(), 1);
            let rot = futures::executor::block_on(run_rotation(&pool.names, start, &cooling, 1, 3, |i| async move {
                Ok(vec![hit(&format!("https://e{i}.example/"))])
            }))
            .unwrap();
            served.extend(rot.served);
        }
        assert_eq!(served, ["duckduckgo", "bing", "rightdao", "duckduckgo"]);
    }

    #[test]
    fn empty_pool_fails_without_requests() {
        let mut cfg = WebEnginesConfig::default();
        cfg.pools.places = Some(vec!["seznam".into()]); // disabled -> empty pool
        let r = rotator(&cfg);
        let err = futures::executor::block_on(r.search_with_report(&pq(SearchCategory::Places))).unwrap_err();
        assert!(err.is_empty());
        assert_eq!(format_reasons(&err), "no engine available in this category's pool");
    }
}
