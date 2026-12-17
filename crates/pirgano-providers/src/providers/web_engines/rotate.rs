//! Pooled mode (`mode = "rotate"`): one `web_engines` provider over the enabled engines.
//!
//! Each search uses only the engine pool of its category (`[providers.web_engines.pools]`), starts
//! with the first engine or the optional round-robin cursor and asks the configured number
//! of engines at once (one by default). Engines in cooldown or skipped by
//! pacing do not count as an attempt, since no request was made. A failing engine (block, pacing
//! skip, transport error) falls over to the next untried one, up to `max_attempts` real attempts.
//! Only a nonempty answer satisfies fanout. Empty pages consume an attempt,
//! but do not claim attribution or suppress the next eligible engine.
//!
//! When nothing answered and the only obstacle was pacing (some engines paced, the rest cooling or
//! failed within the attempt budget), the search waits for the first free slot of a paced engine,
//! up to `pacing_wait_ms` and never past the provider deadline. Waiters queue in arrival order on a
//! per-pool FIFO lock. A search that still finds no engine reports a `paced:` skip, which the
//! engine does not count as a provider failure.

use super::{ALL_ENGINES, Engine, WebEngineProvider, dedupe};
use crate::providers::{ProviderAnswer, ProviderGroup, ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::config::{SEARCH_CATEGORIES, WebEnginesConfig};
use pirgano_core::{Freshness, PirganoError, Result, SearchCategory};
use reqwest::Client;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tracing::debug;

/// One engine as the rotator sees it. Implemented by [`WebEngineProvider`]; tests use fakes.
pub trait Member: Send + Sync {
    fn engine_name(&self) -> &'static str;
    fn is_cooling(&self) -> bool;
    /// Non-blocking search: a pacing skip returns an error starting with `paced:`.
    fn try_search<'a>(
        &'a self,
        q: &'a ProviderQuery,
    ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a;
    /// Resolves once a pacing slot has been taken for this engine.
    fn until_ready(&self) -> impl Future<Output = ()> + Send + '_;
    /// Real request, without a pacing check.
    fn request<'a>(
        &'a self,
        q: &'a ProviderQuery,
    ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a;
}

/// Outcome of one pooled search.
#[derive(Debug, Clone, Default)]
pub struct Rotation {
    /// Engines that answered, in attempt order.
    pub served: Vec<&'static str>,
    /// All answering engines' hits, deduplicated by URL.
    pub hits: Vec<RawHit>,
    /// Each answering engine's own ranked list, in `served` order.
    pub lists: Vec<(&'static str, Vec<RawHit>)>,
    /// Engines that were skipped or failed, with the reason.
    pub reasons: Vec<(&'static str, String)>,
}

/// Reason reported when a member skipped a call because of its minimum request interval.
pub(crate) const PACING_SKIP: &str = "skipped by pacing";
/// Reason reported for a member in cooldown after a block.
pub(crate) const COOLDOWN_SKIP: &str = "cooldown active";
/// Engine-level prefix of a rotated search that made no real request: classified as a skip.
pub(crate) const ROTATION_SKIP_PREFIX: &str = "paced: no web engine free";
/// Time kept for the request itself when bounding the pacing wait by the deadline.
const REQUEST_RESERVE: Duration = Duration::from_millis(1_500);

/// True for a reason that involved no request (pacing, cooldown, wait budget exhausted).
fn is_skip_reason(why: &str) -> bool {
    why == PACING_SKIP || why == COOLDOWN_SKIP || why.starts_with(WAIT_EXHAUSTED)
}

const WAIT_EXHAUSTED: &str = "no free slot within";

/// Start index for this search. Advances the shared cursor by `step` so the next search starts
/// where this one's window ended.
pub(crate) fn next_start(cursor: &AtomicUsize, n: usize, step: usize) -> usize {
    cursor.fetch_add(step, Ordering::Relaxed) % n.max(1)
}

/// Core rotation loop, free of I/O: `attempt(i)` performs the real search for engine `i`.
/// Engines are asked in waves: each wave starts, in parallel, as many untried engines as are still
/// needed to reach `fanout` (bounded by the attempts left), skipping cooling ones. With `fanout = 1`
/// this is plain sequential fallover.
pub(crate) async fn run_rotation<F, Fut>(
    names: &[&'static str],
    start: usize,
    span: usize,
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
    // The first `span` engines in turn from `start`, then the rest in pool order.
    let span = if span == 0 { n } else { span.min(n) };
    let mut order = (0..span).map(|k| (start + k) % span).chain(span..n);
    loop {
        let need = fanout.saturating_sub(out.served.len());
        let wave_size = need.min(max_attempts.saturating_sub(attempts));
        if wave_size == 0 {
            break;
        }
        let mut wave = Vec::with_capacity(wave_size);
        while wave.len() < wave_size {
            let Some(i) = order.next() else { break };
            if cooling[i] {
                out.reasons.push((names[i], COOLDOWN_SKIP.to_string()));
            } else {
                wave.push(i);
            }
        }
        if wave.is_empty() {
            break;
        }
        let results = futures::future::join_all(wave.iter().map(|&i| attempt(i))).await;
        for (i, result) in wave.into_iter().zip(results) {
            match result {
                Ok(hits) => {
                    attempts += 1;
                    out.served.push(names[i]);
                    out.hits.extend(hits.iter().cloned());
                    out.lists.push((names[i], dedupe(hits)));
                }
                // Pacing skips happen before any request, so they leave the attempt budget alone.
                Err(msg) if msg == PACING_SKIP => out.reasons.push((names[i], msg)),
                Err(msg) => {
                    attempts += 1;
                    out.reasons.push((names[i], msg));
                }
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
    if reasons.iter().all(|(_, why)| is_skip_reason(why)) {
        format!("{ROTATION_SKIP_PREFIX}: {}", parts.join("; "))
    } else {
        format!("all engines failed: {}", parts.join("; "))
    }
}

/// Turns a member error into a short reason. Skips are reworded so an aggregated failure message
/// cannot be mistaken for a `paced:` skip by the engine; only [`format_reasons`] decides that.
fn reason_text(msg: String) -> String {
    if msg.starts_with(super::COOLDOWN_SKIP_PREFIX) {
        COOLDOWN_SKIP.to_string()
    } else if msg.starts_with("paced:") {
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
    /// Engines asked per search (`WebEnginesConfig::fanout_for`, unclamped).
    fanout: usize,
    cursor: AtomicUsize,
    /// Round-robin over the pool (`WebEnginesConfig::rotate`); otherwise always the first
    /// engine, the rest as fallbacks in pool order.
    rotate: bool,
    /// Engines the rotation spreads over (`WebEnginesConfig::rotate_over`, 0 = all).
    span: usize,
    /// FIFO turn for searches waiting on a pacing slot (tokio's mutex is fair).
    wait_turn: tokio::sync::Mutex<()>,
}

pub struct WebEnginesRotator<M = WebEngineProvider> {
    members: Vec<M>,
    pools: Vec<Pool>,
    max_attempts: usize,
    pacing_wait: Duration,
    intervals: Vec<Duration>,
    last_batch: tokio::sync::Mutex<Option<Instant>>,
}

impl<M: Member> WebEnginesRotator<M> {
    /// `cfg` supplies the per-category pools; engines missing from `members` are dropped from them.
    pub(crate) fn new(members: Vec<M>, cfg: &WebEnginesConfig) -> Self {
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
                    fanout: cfg.fanout_for(category),
                    cursor: AtomicUsize::new(0),
                    rotate: cfg.rotate,
                    span: cfg.rotate_over,
                    wait_turn: tokio::sync::Mutex::new(()),
                }
            })
            .collect();
        let intervals = members
            .iter()
            .map(|m| {
                cfg.engine(m.engine_name())
                    .map_or(Duration::ZERO, |e| Duration::from_millis(e.min_interval_ms))
            })
            .collect();
        Self {
            members,
            pools,
            max_attempts: cfg.max_attempts,
            pacing_wait: Duration::from_millis(cfg.pacing_wait_ms),
            intervals,
            last_batch: Default::default(),
        }
    }

    /// Engines asked per `category` search, clamped to the pool size (0 for an empty pool).
    pub fn pool_fanout(&self, category: SearchCategory) -> usize {
        self.pools
            .iter()
            .find(|p| p.category == category)
            .map_or(0, |p| p.fanout.min(p.members.len()))
    }

    /// Engines that may answer a `category` search, in rotation order.
    pub fn pool_names(&self, category: SearchCategory) -> &[&'static str] {
        self.pools
            .iter()
            .find(|p| p.category == category)
            .map(|p| p.names.as_slice())
            .unwrap_or(&[])
    }

    /// How long this search may wait for a pacing slot: `pacing_wait_ms`, cut so the request
    /// still has [`REQUEST_RESERVE`] before the caller's deadline.
    fn wait_budget(&self, deadline: Option<Instant>) -> Duration {
        match deadline {
            Some(d) => self.pacing_wait.min(
                d.saturating_duration_since(Instant::now())
                    .saturating_sub(REQUEST_RESERVE),
            ),
            None => self.pacing_wait,
        }
    }

    /// One pooled search over the query category's pool, reporting which engines served it.
    pub async fn search_with_report(
        &self,
        q: &ProviderQuery,
    ) -> std::result::Result<Rotation, Vec<(&'static str, String)>> {
        self.rotate_scoped(q, &[], None).await
    }

    async fn rotate_scoped(
        &self,
        q: &ProviderQuery,
        excluded: &[String],
        accept: Option<&(dyn for<'hit> Fn(&'hit RawHit) -> bool + Sync)>,
    ) -> std::result::Result<Rotation, Vec<(&'static str, String)>> {
        let Some(pool) = self.pools.iter().find(|p| p.category == q.category) else {
            return Err(Vec::new());
        };
        let filtered;
        let (eligible, names) = if excluded.is_empty() {
            (pool.members.as_slice(), pool.names.as_slice())
        } else {
            filtered = pool
                .members
                .iter()
                .copied()
                .zip(pool.names.iter().copied())
                .filter(|(_, name)| !excluded.iter().any(|e| e == name))
                .unzip::<_, _, Vec<_>, Vec<_>>();
            (filtered.0.as_slice(), filtered.1.as_slice())
        };
        let n = eligible.len();
        if n == 0 {
            return Err(Vec::new());
        }
        let fanout = pool.fanout.clamp(1, n);
        let max_attempts = self.max_attempts.max(fanout);
        let span = if pool.span == 0 { n } else { pool.span.min(n) };
        let start = if pool.rotate {
            next_start(&pool.cursor, span, fanout)
        } else {
            0
        };
        let cooling: Vec<bool> = eligible
            .iter()
            .map(|&i| self.members[i].is_cooling())
            .collect();
        let first = (0..span)
            .map(|i| (start + i) % span)
            .chain(span..n)
            .find(|&k| !cooling[k]);
        let fallback =
            fanout == 1 && max_attempts > 1 && cooling.iter().filter(|&&c| !c).count() > 1;
        let attempt = |k: usize| {
            let member = &self.members[eligible[k]];
            async move {
                let deadline = q.deadline;
                let hits = super::scoped_request(
                    deadline,
                    fallback && Some(k) == first,
                    member.try_search(q),
                )
                .await
                .map_err(reason_text)?;
                check_scope(hits, accept, q.limit)
            }
        };
        let mut reasons =
            match run_rotation(names, start, span, &cooling, fanout, max_attempts, attempt).await {
                Ok(rotation) => return Ok(rotation),
                Err(reasons) => reasons,
            };

        // Nothing answered. Wait for a paced engine only if the attempt budget is not spent.
        let real_attempts = reasons
            .iter()
            .filter(|(_, why)| !is_skip_reason(why))
            .count();
        if real_attempts >= max_attempts {
            return Err(reasons);
        }
        let mut paced: Vec<usize> = (0..n)
            .filter(|&k| {
                reasons
                    .iter()
                    .any(|(name, why)| *name == names[k] && why == PACING_SKIP)
                    && !self.members[eligible[k]].is_cooling()
            })
            .collect();
        if paced.is_empty() {
            return Err(reasons);
        }
        let mut remaining = self.wait_budget(q.deadline);
        for _ in real_attempts..max_attempts {
            let budget = remaining.min(self.wait_budget(q.deadline));
            if budget.is_zero() {
                reasons.push(("pacing", format!("{WAIT_EXHAUSTED} 0ms")));
                return Err(reasons);
            }
            let started = Instant::now();
            let waited = tokio::time::timeout(budget, async {
                let _turn = pool.wait_turn.lock().await;
                let ready = paced
                    .iter()
                    .map(|&k| Box::pin(self.members[eligible[k]].until_ready()));
                let ((), idx, _) = futures::future::select_all(ready).await;
                paced[idx]
            })
            .await;
            let Ok(k) = waited else {
                reasons.push((
                    "pacing",
                    format!("{WAIT_EXHAUSTED} {}ms", budget.as_millis()),
                ));
                return Err(reasons);
            };
            remaining = remaining.saturating_sub(started.elapsed());
            debug!(
                engine = names[k],
                waited_ms = started.elapsed().as_millis() as u64,
                "web engines: pacing slot after wait"
            );
            let deadline = q.deadline;
            match super::scoped_request(deadline, false, self.members[eligible[k]].request(q))
                .await
                .and_then(|hits| check_scope(hits, accept, q.limit))
            {
                Ok(hits) => {
                    let hits = dedupe(hits);
                    return Ok(Rotation {
                        served: vec![names[k]],
                        lists: vec![(names[k], hits.clone())],
                        hits,
                        reasons,
                    });
                }
                Err(msg) => {
                    reasons.push((names[k], msg));
                    paced.retain(|&i| i != k && !self.members[eligible[i]].is_cooling());
                    if paced.is_empty() {
                        break;
                    }
                }
            }
        }
        Err(reasons)
    }
}

#[async_trait]
impl<M: Member + 'static> SearchProvider for WebEnginesRotator<M> {
    fn name(&self) -> &'static str {
        "web_engines"
    }

    async fn pace_places_batch(&self, town_wait: Duration) {
        let Some(pool) = self
            .pools
            .iter()
            .find(|p| p.category == SearchCategory::Places)
        else {
            return;
        };
        if pool.rotate {
            return;
        }
        // Hold only the FIFO admission lock. Interactive traffic and unrelated
        // providers never wait here. The actual engine limiter stays authoritative.
        let mut last = self.last_batch.lock().await;
        let Some(&index) = pool
            .members
            .iter()
            .find(|&&i| !self.members[i].is_cooling())
        else {
            return;
        };
        let interval = self.intervals[index];
        if !interval.is_zero()
            && let Some(previous) = *last
        {
            let gap = interval
                .saturating_add(town_wait)
                .saturating_add(Duration::from_millis(25));
            tokio::time::sleep(gap.saturating_sub(previous.elapsed())).await;
        }
        *last = Some(Instant::now());
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        Ok(self.search_report(q).await?.hits)
    }

    async fn search_report(&self, q: &ProviderQuery) -> Result<ProviderAnswer> {
        to_answer(q, self.search_with_report(q).await)
    }

    async fn search_grouped(
        &self,
        q: &ProviderQuery,
        group: &ProviderGroup,
    ) -> Result<ProviderAnswer> {
        to_answer(
            q,
            self.rotate_scoped(q, group.social.exclusions(), None).await,
        )
    }

    async fn search_filtered(
        &self,
        q: &ProviderQuery,
        excluded: &[String],
        accept: &(dyn for<'hit> Fn(&'hit RawHit) -> bool + Sync),
    ) -> Result<ProviderAnswer> {
        if self
            .pool_names(q.category)
            .iter()
            .all(|n| excluded.iter().any(|e| e == n))
        {
            return Err(PirganoError::Config(
                "No eligible HTML engine in this pool".into(),
            ));
        }
        let result = self.rotate_scoped(q, excluded, Some(accept)).await;
        to_answer(q, result)
    }
}

const NO_MATCH: &str = "no matching indexed links";

fn check_scope(
    mut hits: Vec<RawHit>,
    accept: Option<&(dyn for<'hit> Fn(&'hit RawHit) -> bool + Sync)>,
    limit: usize,
) -> std::result::Result<Vec<RawHit>, String> {
    if let Some(matches) = accept {
        hits.retain(matches);
    }
    if hits.is_empty() {
        return Err(NO_MATCH.into());
    }
    hits.truncate(limit.max(1));
    Ok(hits)
}

fn to_answer(
    q: &ProviderQuery,
    result: std::result::Result<Rotation, Vec<(&'static str, String)>>,
) -> Result<ProviderAnswer> {
    // A genuine empty response consumes an attempt. Preserve the reasons
    // for missing coverage without treating the whole pool as broken.
    if let Err(reasons) = &result
        && reasons.iter().any(|(_, why)| why == NO_MATCH)
    {
        let unavailable = reasons
            .iter()
            .filter(|(_, why)| why != NO_MATCH)
            .map(|(name, why)| format!("{name} ({why})"))
            .collect::<Vec<_>>();
        if unavailable.is_empty() {
            return Ok(ProviderAnswer::default());
        }
        return Err(PirganoError::IncompleteSearch(unavailable.join(", ")));
    }
    match result {
        Ok(mut rotation) => {
            debug!(served_by = ?rotation.served, failed = rotation.reasons.len(), "web engines answered");
            let limit = q.limit.max(1);
            rotation.hits.truncate(limit);
            for (_, list) in &mut rotation.lists {
                list.truncate(limit);
            }
            Ok(ProviderAnswer {
                hits: rotation.hits,
                served_by: rotation.served,
                ranked_lists: rotation.lists,
            })
        }
        Err(reasons) => Err(PirganoError::Provider {
            provider: "web_engines".into(),
            message: format_reasons(&reasons),
        }),
    }
}

/// One step of `pirgano engines test rotate`.
#[derive(Debug, Clone)]
pub struct RotateStep {
    pub search: usize,
    pub served: Vec<&'static str>,
    pub hits: usize,
    pub first_urls: Vec<String>,
    pub failures: Vec<(&'static str, String)>,
    pub latency_ms: u128,
}

/// Runs `searches` consecutive pooled searches over the `category` pool of `cfg`, with every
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
        deadline: None,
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
            let r = futures::executor::block_on(run_rotation(
                &NAMES,
                start,
                0,
                &cooling,
                1,
                3,
                |i| async move { Ok(vec![hit(&format!("https://e{i}.example/"))]) },
            ))
            .unwrap();
            served.push(r.served[0]);
        }
        assert_eq!(
            served,
            vec![
                "duckduckgo",
                "bing",
                "mwmbl",
                "seznam",
                "rightdao",
                "duckduckgo"
            ]
        );
    }

    #[test]
    fn rotate_over_two_splits_the_start_and_keeps_the_rest_as_fallbacks() {
        // NAMES[..3] = duckduckgo, bing, mwmbl; spread over the first two only.
        let cursor = AtomicUsize::new(0);
        let cooling = [false; 3];
        let mut firsts = Vec::new();
        for _ in 0..4 {
            let start = next_start(&cursor, 2, 1);
            let calls = RefCell::new(Vec::new());
            let err = futures::executor::block_on(run_rotation(
                &NAMES[..3],
                start,
                2,
                &cooling,
                1,
                3,
                |i| {
                    calls.borrow_mut().push(NAMES[i]);
                    async move { Err::<Vec<RawHit>, _>("blocked".to_string()) }
                },
            ));
            assert!(err.is_err());
            let calls = calls.into_inner();
            firsts.push(calls[0]);
            assert_eq!(
                calls[2], "mwmbl",
                "the engine outside the span is the last fallback"
            );
        }
        assert_eq!(firsts, vec!["duckduckgo", "bing", "duckduckgo", "bing"]);
    }

    #[test]
    fn cooling_engine_is_skipped_without_an_attempt() {
        let cooling = [true, false, false, false, false];
        let calls = RefCell::new(Vec::new());
        let r = futures::executor::block_on(run_rotation(&NAMES, 0, 0, &cooling, 1, 3, |i| {
            calls.borrow_mut().push(i);
            async move { Ok(vec![hit("https://ok.example/")]) }
        }))
        .unwrap();
        assert_eq!(r.served, vec!["bing"]);
        assert_eq!(*calls.borrow(), vec![1]);
        assert_eq!(
            r.reasons,
            vec![("duckduckgo", "cooldown active".to_string())]
        );
    }

    #[test]
    fn pacing_skip_does_not_consume_an_attempt() {
        let cooling = [false; 5];
        let calls = RefCell::new(Vec::new());
        // Two paced engines, then a block, then success: with max_attempts = 2 the paced ones
        // must not use up the budget, so the fourth engine still gets its turn.
        let r = futures::executor::block_on(run_rotation(&NAMES, 0, 0, &cooling, 1, 2, |i| {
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
        let r = futures::executor::block_on(run_rotation(
            &NAMES,
            0,
            0,
            &cooling,
            1,
            3,
            |i| async move {
                if i == 0 {
                    Err("blocked HTTP 403".to_string())
                } else {
                    Ok(vec![hit("https://bing-ok.example/")])
                }
            },
        ))
        .unwrap();
        assert_eq!(r.served, vec!["bing"]);
        assert_eq!(r.hits.len(), 1);
        assert_eq!(
            r.reasons,
            vec![("duckduckgo", "blocked HTTP 403".to_string())]
        );
    }

    #[test]
    fn respects_max_attempts() {
        let cooling = [false; 5];
        let calls = RefCell::new(0usize);
        let err = futures::executor::block_on(run_rotation(&NAMES, 0, 0, &cooling, 1, 2, |_| {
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
        let err = futures::executor::block_on(run_rotation(
            &NAMES,
            0,
            0,
            &cooling,
            1,
            3,
            |i| async move {
                Err(match i {
                    0 => "rate_limited HTTP 429".to_string(),
                    _ => "HTTP 500".to_string(),
                })
            },
        ))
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
        let r = futures::executor::block_on(run_rotation(
            &NAMES,
            3,
            0,
            &cooling,
            2,
            5,
            |i| async move { Ok(vec![hit(&format!("https://e{i}.example/"))]) },
        ))
        .unwrap();
        assert_eq!(r.served, vec!["seznam", "rightdao"]);
        assert_eq!(r.hits.len(), 2);
    }

    #[test]
    fn pacing_skips_are_reworded() {
        assert_eq!(
            reason_text(super::super::PACED_SKIP_MSG.into()),
            "skipped by pacing"
        );
        assert_eq!(
            reason_text("paced: cooldown active, 12s left".into()),
            "cooldown active"
        );
        assert_eq!(reason_text("HTTP 500".into()), "HTTP 500");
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
            deadline: None,
        }
    }

    #[test]
    fn pools_follow_the_category() {
        let r = rotator(&WebEnginesConfig::default());
        assert_eq!(
            r.pool_names(SearchCategory::Travel),
            ["bing", "duckduckgo", "rightdao"]
        );
        assert_eq!(
            r.pool_names(SearchCategory::Places),
            ["duckduckgo", "bing", "rightdao"]
        );
        assert_eq!(
            r.pool_names(SearchCategory::Tech),
            ["duckduckgo", "bing", "rightdao"]
        );
        assert_eq!(
            r.pool_names(SearchCategory::General),
            ["duckduckgo", "bing", "rightdao"]
        );
        // Seznam is off by default, so not even `all` has it; Mwmbl is never pooled.
        assert_eq!(
            r.pool_names(SearchCategory::All),
            ["duckduckgo", "bing", "rightdao"]
        );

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
        // search walked, in which order. Travel is set back to one engine per search (rotation).
        let mut cfg = WebEnginesConfig::default();
        cfg.rotate = true;
        let r = rotator(&cfg);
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
        assert_eq!(
            walked(SearchCategory::Travel),
            ["bing", "duckduckgo", "rightdao"]
        );
        assert_eq!(
            walked(SearchCategory::Travel),
            ["duckduckgo", "rightdao", "bing"]
        );
        // Tech has its own cursor: a travel search did not move it.
        assert_eq!(
            walked(SearchCategory::Tech),
            ["duckduckgo", "bing", "rightdao"]
        );
        assert_eq!(
            walked(SearchCategory::Travel),
            ["rightdao", "bing", "duckduckgo"]
        );
        assert_eq!(
            walked(SearchCategory::Travel),
            ["bing", "duckduckgo", "rightdao"]
        );
    }

    #[test]
    fn served_engines_cycle_within_the_travel_pool() {
        let r = rotator(&WebEnginesConfig::default());
        let pool = r
            .pools
            .iter()
            .find(|p| p.category == SearchCategory::Travel)
            .unwrap();
        let cooling = vec![false; pool.names.len()];
        let mut served = Vec::new();
        for _ in 0..4 {
            let start = next_start(&pool.cursor, pool.names.len(), 1);
            let rot = futures::executor::block_on(run_rotation(
                &pool.names,
                start,
                0,
                &cooling,
                1,
                3,
                |i| async move { Ok(vec![hit(&format!("https://e{i}.example/"))]) },
            ))
            .unwrap();
            served.extend(rot.served);
        }
        assert_eq!(served, ["bing", "duckduckgo", "rightdao", "bing"]);
    }

    #[test]
    fn empty_pool_fails_without_requests() {
        let mut cfg = WebEnginesConfig::default();
        cfg.pools.places = Some(vec!["seznam".into()]); // disabled -> empty pool
        let r = rotator(&cfg);
        let err = futures::executor::block_on(r.search_with_report(&pq(SearchCategory::Places)))
            .unwrap_err();
        assert!(err.is_empty());
        assert_eq!(
            format_reasons(&err),
            "no engine available in this category's pool"
        );
    }

    /// Network-free engine: pacing with a fixed interval, scripted request outcome.
    struct Fake {
        name: &'static str,
        interval: Duration,
        next_free: std::sync::Mutex<Instant>,
        cooling: bool,
        stall: bool,
        empty: bool,
        fail_with: Option<&'static str>,
        requests: AtomicUsize,
    }

    impl Fake {
        /// `busy_for`: how long until its first pacing slot frees up.
        fn new(name: &'static str, interval_ms: u64, busy_for_ms: u64) -> Self {
            Self {
                name,
                interval: Duration::from_millis(interval_ms),
                next_free: std::sync::Mutex::new(
                    Instant::now() + Duration::from_millis(busy_for_ms),
                ),
                cooling: false,
                stall: false,
                empty: false,
                fail_with: None,
                requests: AtomicUsize::new(0),
            }
        }

        fn take_slot(&self) -> std::result::Result<(), Duration> {
            let mut next = self.next_free.lock().unwrap();
            let now = Instant::now();
            if now < *next {
                return Err(*next - now);
            }
            *next = now + self.interval;
            Ok(())
        }

        fn answer(&self) -> std::result::Result<Vec<RawHit>, String> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            if self.empty {
                return Ok(Vec::new());
            }
            match self.fail_with {
                Some(msg) => Err(msg.to_string()),
                None => Ok(vec![hit(&format!("https://{}.example/", self.name))]),
            }
        }
    }

    impl Member for Fake {
        fn engine_name(&self) -> &'static str {
            self.name
        }
        fn is_cooling(&self) -> bool {
            self.cooling
        }
        fn try_search<'a>(
            &'a self,
            _q: &'a ProviderQuery,
        ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a {
            async move {
                if self.cooling {
                    return Err(format!("{}, 600s left", super::super::COOLDOWN_SKIP_PREFIX));
                }
                match self.take_slot() {
                    Ok(()) if self.stall => std::future::pending().await,
                    Ok(()) => self.answer(),
                    Err(_) => Err(super::super::PACED_SKIP_MSG.to_string()),
                }
            }
        }
        fn until_ready(&self) -> impl Future<Output = ()> + Send + '_ {
            async move {
                while let Err(wait) = self.take_slot() {
                    tokio::time::sleep(wait).await;
                }
            }
        }
        fn request<'a>(
            &'a self,
            _q: &'a ProviderQuery,
        ) -> impl Future<Output = std::result::Result<Vec<RawHit>, String>> + Send + 'a {
            async move { self.answer() }
        }
    }

    #[tokio::test]
    async fn batch_waits_once_per_slot_even_for_concurrent_requests() {
        let mut cfg = WebEnginesConfig::default();
        cfg.duckduckgo.min_interval_ms = 20;
        let r = WebEnginesRotator::new(travel_fakes([0, 0, 0]), &cfg);
        let start = Instant::now();
        tokio::join!(
            r.pace_places_batch(Duration::ZERO),
            r.pace_places_batch(Duration::ZERO),
            r.pace_places_batch(Duration::ZERO)
        );
        assert!(start.elapsed() >= Duration::from_millis(85));
        assert!(
            r.members
                .iter()
                .all(|m| m.requests.load(Ordering::Relaxed) == 0)
        );
    }

    #[tokio::test]
    async fn cooldown_uses_fallback_interval_and_rotation_skips_queue() {
        let mut cfg = WebEnginesConfig::default();
        cfg.duckduckgo.min_interval_ms = 10_000;
        cfg.bing.min_interval_ms = 0;
        let mut engines = travel_fakes([0, 0, 0]);
        engines[0].cooling = true;
        let r = WebEnginesRotator::new(engines, &cfg);
        r.pace_places_batch(Duration::ZERO).await;
        tokio::time::timeout(
            Duration::from_millis(200),
            r.pace_places_batch(Duration::ZERO),
        )
        .await
        .unwrap();
        cfg.rotate = true;
        let r = WebEnginesRotator::new(travel_fakes([0, 0, 0]), &cfg);
        r.pace_places_batch(Duration::ZERO).await;
        assert!(r.last_batch.lock().await.is_none());
    }

    fn fake_rotator(members: Vec<Fake>, pacing_wait_ms: u64) -> WebEnginesRotator<Fake> {
        let mut cfg = WebEnginesConfig {
            pacing_wait_ms,
            ..WebEnginesConfig::default()
        };
        ddg_first(&mut cfg);
        WebEnginesRotator::new(members, &cfg)
    }

    /// The fake members' order (DuckDuckGo, Bing, RightDAO) as the travel and places pools, so
    /// the mechanics tests do not depend on which engine leads by default.
    fn ddg_first(cfg: &mut WebEnginesConfig) {
        let order: Vec<String> = ["duckduckgo", "bing", "rightdao"]
            .map(String::from)
            .to_vec();
        cfg.pools.places = Some(order.clone());
        cfg.pools.travel = Some(order);
    }

    /// Places and travel ask every engine at once (`fanouts = 0`), as an opt-in.
    fn parallel_rotator(members: Vec<Fake>, pacing_wait_ms: u64) -> WebEnginesRotator<Fake> {
        let mut cfg = WebEnginesConfig {
            pacing_wait_ms,
            ..WebEnginesConfig::default()
        };
        cfg.fanouts.places = Some(0);
        cfg.fanouts.travel = Some(0);
        ddg_first(&mut cfg);
        WebEnginesRotator::new(members, &cfg)
    }

    #[tokio::test]
    async fn places_ask_the_first_engine_and_fall_back_in_pool_order() {
        let r = fake_rotator(travel_fakes([0, 0, 0]), 0);
        assert_eq!(r.pool_fanout(SearchCategory::Places), 1);
        let first = r.search_report(&pq(SearchCategory::Places)).await.unwrap();
        assert_eq!(first.served_by, vec!["duckduckgo"]);
        // Right after, DuckDuckGo waits out its 4 s interval: the next engine in order answers.
        let second = r.search_report(&pq(SearchCategory::Places)).await.unwrap();
        assert_eq!(second.served_by, vec!["bing"]);
        // DuckDuckGo paced: Bing answers; both paced: Right Dao.
        let r = fake_rotator(travel_fakes([5_000, 0, 0]), 0);
        assert_eq!(
            r.search_report(&pq(SearchCategory::Places))
                .await
                .unwrap()
                .served_by,
            vec!["bing"]
        );
        let r = fake_rotator(travel_fakes([5_000, 5_000, 0]), 0);
        assert_eq!(
            r.search_report(&pq(SearchCategory::Places))
                .await
                .unwrap()
                .served_by,
            vec!["rightdao"]
        );
    }

    fn travel_fakes(busy_ms: [u64; 3]) -> Vec<Fake> {
        vec![
            Fake::new("duckduckgo", 4_000, busy_ms[0]),
            Fake::new("bing", 4_000, busy_ms[1]),
            Fake::new("rightdao", 2_000, busy_ms[2]),
        ]
    }

    #[tokio::test]
    async fn all_paced_waits_for_the_first_free_slot() {
        // Every engine is busy; rightdao frees up first (150 ms), well inside the 2 s budget.
        let r = fake_rotator(travel_fakes([5_000, 5_000, 150]), 2_000);
        let t0 = Instant::now();
        let rot = r
            .search_with_report(&pq(SearchCategory::Places))
            .await
            .unwrap();
        assert!(t0.elapsed() >= Duration::from_millis(140), "did not wait");
        assert_eq!(rot.served, vec!["rightdao"]);
        assert_eq!(rot.hits.len(), 1);
        assert_eq!(r.members[2].requests.load(Ordering::SeqCst), 1);
        // The paced engines were skipped without a request.
        assert_eq!(r.members[0].requests.load(Ordering::SeqCst), 0);
        assert_eq!(r.members[1].requests.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn concurrent_searches_queue_for_slots_instead_of_failing() {
        // Three engines free at 0 ms, 60 ms and 120 ms, each 100 ms interval: five concurrent
        // searches all get served within the budget.
        let members = vec![
            Fake::new("duckduckgo", 100, 0),
            Fake::new("bing", 100, 60),
            Fake::new("rightdao", 100, 120),
        ];
        let r = fake_rotator(members, 1_000);
        let q = pq(SearchCategory::Places);
        let results = futures::future::join_all((0..5).map(|_| r.search_with_report(&q))).await;
        let served: Vec<_> = results
            .into_iter()
            .map(|res| res.expect("served").served[0])
            .collect();
        assert_eq!(served.len(), 5);
        let total: usize = r
            .members
            .iter()
            .map(|m| m.requests.load(Ordering::SeqCst))
            .sum();
        assert_eq!(total, 5);
    }

    #[tokio::test]
    async fn wait_budget_exceeded_is_a_skip_not_a_failure() {
        let r = fake_rotator(travel_fakes([5_000, 5_000, 5_000]), 100);
        let err = r
            .search(&pq(SearchCategory::Places))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(ROTATION_SKIP_PREFIX), "{err}");
        assert!(err.contains("no free slot within 100ms"), "{err}");
        assert!(
            r.members
                .iter()
                .all(|m| m.requests.load(Ordering::SeqCst) == 0)
        );
    }

    #[tokio::test]
    async fn all_cooling_is_a_skip_without_waiting() {
        let mut members = travel_fakes([0, 0, 0]);
        for m in &mut members {
            m.cooling = true;
        }
        let r = fake_rotator(members, 2_000);
        let t0 = Instant::now();
        let err = r
            .search(&pq(SearchCategory::Places))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            t0.elapsed() < Duration::from_millis(100),
            "waited on cooling engines"
        );
        assert!(err.contains("paced: no web engine free"), "{err}");
        assert!(err.contains("rightdao: cooldown active"), "{err}");
    }

    #[tokio::test]
    async fn one_rate_limited_engine_does_not_stop_the_wait_for_the_others() {
        // duckduckgo answers 429 (real failure), bing is paced and frees at 100 ms: wait for bing.
        let mut members = travel_fakes([0, 100, 5_000]);
        members[0].fail_with = Some("rate_limited HTTP 429");
        let r = fake_rotator(members, 2_000);
        let rot = r
            .search_with_report(&pq(SearchCategory::Places))
            .await
            .unwrap();
        assert_eq!(rot.served, vec!["bing"]);
        assert!(
            rot.reasons
                .contains(&("duckduckgo", "rate_limited HTTP 429".to_string()))
        );
    }

    #[tokio::test]
    async fn real_failures_still_fail() {
        let mut members = travel_fakes([0, 0, 0]);
        for m in &mut members {
            m.fail_with = Some("request failed: connection reset");
        }
        let r = fake_rotator(members, 2_000);
        let err = r
            .search(&pq(SearchCategory::Places))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("all engines failed"), "{err}");
        assert!(!err.contains("paced:"), "{err}");
    }

    #[tokio::test]
    async fn served_by_names_the_answering_engine() {
        // Tech keeps one engine per search.
        let members = vec![
            Fake::new("duckduckgo", 4_000, 0),
            Fake::new("bing", 4_000, 0),
        ];
        let r = fake_rotator(members, 2_000);
        let answer = r.search_report(&pq(SearchCategory::Tech)).await.unwrap();
        assert_eq!(answer.served_by, vec!["duckduckgo"]);
        assert_eq!(answer.hits.len(), 1);
        assert_eq!(answer.ranked_lists.len(), 1);
        assert_eq!(answer.ranked_lists[0].0, "duckduckgo");
    }

    #[tokio::test]
    async fn places_ask_every_engine_of_the_pool_in_parallel() {
        let r = parallel_rotator(travel_fakes([0, 0, 0]), 0);
        assert_eq!(r.pool_fanout(SearchCategory::Places), 3);
        assert_eq!(r.pool_fanout(SearchCategory::Travel), 3);
        assert_eq!(r.pool_fanout(SearchCategory::Tech), 1);
        let answer = r.search_report(&pq(SearchCategory::Places)).await.unwrap();
        assert_eq!(answer.served_by, vec!["duckduckgo", "bing", "rightdao"]);
        // One ranked list per engine, so fusion can count agreement between them.
        let names: Vec<_> = answer
            .ranked_lists
            .iter()
            .map(|(n, l)| (*n, l.len()))
            .collect();
        assert_eq!(names, vec![("duckduckgo", 1), ("bing", 1), ("rightdao", 1)]);
        assert_eq!(answer.hits.len(), 3);
        assert!(
            r.members
                .iter()
                .all(|m| m.requests.load(Ordering::SeqCst) == 1)
        );
    }

    #[tokio::test]
    async fn paced_and_cooling_engines_are_skipped_while_the_others_answer() {
        // bing is paced, rightdao is cooling: duckduckgo alone answers, without any wait.
        let mut members = travel_fakes([0, 5_000, 0]);
        members[2].cooling = true;
        let r = parallel_rotator(members, 2_000);
        let t0 = Instant::now();
        let rot = r
            .search_with_report(&pq(SearchCategory::Places))
            .await
            .unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(100),
            "waited although an engine answered"
        );
        assert_eq!(rot.served, vec!["duckduckgo"]);
        assert_eq!(rot.lists.len(), 1);
        assert!(
            rot.reasons
                .contains(&("bing", "skipped by pacing".to_string()))
        );
        assert!(
            rot.reasons
                .contains(&("rightdao", "cooldown active".to_string()))
        );
        assert_eq!(r.members[1].requests.load(Ordering::SeqCst), 0);
        assert_eq!(r.members[2].requests.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_failing_engine_does_not_fail_the_parallel_search() {
        let mut members = travel_fakes([0, 0, 0]);
        members[0].fail_with = Some("request failed: timed out");
        let r = parallel_rotator(members, 0);
        let answer = r.search_report(&pq(SearchCategory::Places)).await.unwrap();
        assert_eq!(answer.served_by, vec!["bing", "rightdao"]);
    }

    #[test]
    fn parallel_wave_falls_over_to_untried_engines() {
        // fanout 2 over 4 engines: the first wave asks 0 and 1; 0 is blocked, so a second wave
        // asks 2 to reach two answers.
        let cooling = [false; 4];
        let calls = RefCell::new(Vec::new());
        let r = futures::executor::block_on(run_rotation(&NAMES[..4], 0, 0, &cooling, 2, 3, |i| {
            calls.borrow_mut().push(i);
            async move {
                if i == 0 {
                    Err("blocked HTTP 403".to_string())
                } else {
                    Ok(vec![hit(&format!("https://e{i}.example/"))])
                }
            }
        }))
        .unwrap();
        assert_eq!(*calls.borrow(), vec![0, 1, 2]);
        assert_eq!(r.served, vec!["bing", "mwmbl"]);
        assert_eq!(r.lists.len(), 2);
    }

    #[test]
    fn wait_budget_respects_the_deadline() {
        let r = fake_rotator(travel_fakes([0, 0, 0]), 2_000);
        assert_eq!(r.wait_budget(None), Duration::from_millis(2_000));
        let far = Instant::now() + Duration::from_secs(10);
        assert_eq!(r.wait_budget(Some(far)), Duration::from_millis(2_000));
        let near = Instant::now() + Duration::from_millis(2_000);
        assert!(r.wait_budget(Some(near)) <= Duration::from_millis(500));
        assert_eq!(r.wait_budget(Some(Instant::now())), Duration::ZERO);
    }
    #[tokio::test]
    async fn scoped_rotation_skips_unusable_results_and_excluded_members() {
        let r = fake_rotator(travel_fakes([0, 0, 0]), 0);
        let q = pq(SearchCategory::General);
        let answer = r
            .search_filtered(&q, &["bing".into()], &|hit| hit.url.contains("rightdao"))
            .await
            .unwrap();
        assert_eq!(answer.served_by, ["rightdao"]);
        assert_eq!(r.members[0].requests.load(Ordering::Relaxed), 1);
        assert_eq!(r.members[1].requests.load(Ordering::Relaxed), 0);
        assert!(check_scope(vec![], Some(&|_| true), 1).is_err());
        assert_eq!(check_scope(vec![], None, 1).unwrap_err(), NO_MATCH);
    }
    #[tokio::test]
    async fn general_empty_page_uses_next_engine_without_false_attribution() {
        for waits in [[0, 0, 0], [10, 25, 40]] {
            let mut members = travel_fakes(waits);
            members[0].empty = true;
            let r = fake_rotator(members, 600);
            let result = r.search_report(&pq(SearchCategory::General)).await.unwrap();
            assert_eq!(result.served_by, ["bing"]);
            assert_eq!(result.hits.len(), 1);
            assert_eq!(r.members[2].requests.load(Ordering::Relaxed), 0);
        }
    }

    #[tokio::test]
    async fn general_no_matches_preserve_attempt_budget_and_error_state() {
        let mut members = travel_fakes([0, 0, 0]);
        for m in &mut members {
            m.empty = true;
        }
        let cfg = WebEnginesConfig {
            max_attempts: 2,
            ..Default::default()
        };
        let r = WebEnginesRotator::new(members, &cfg);
        let result = r.search_report(&pq(SearchCategory::General)).await.unwrap();
        assert!(result.served_by.is_empty() && result.hits.is_empty());
        assert_eq!(r.members[2].requests.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn scoped_misses_consume_budget_without_tripping_breaker() {
        let cfg = WebEnginesConfig {
            max_attempts: 2,
            ..Default::default()
        };
        let r = WebEnginesRotator::new(travel_fakes([0, 0, 0]), &cfg);
        let answer = r
            .search_filtered(&pq(SearchCategory::General), &[], &|_| false)
            .await
            .unwrap();
        assert!(answer.hits.is_empty());
        assert!(answer.served_by.is_empty());
        assert_eq!(r.members[2].requests.load(Ordering::Relaxed), 0);
    }
    #[tokio::test]
    async fn scoped_wait_continues_after_an_unusable_first_answer() {
        let r = fake_rotator(travel_fakes([20, 40, 60]), 600);
        let answer = r
            .search_filtered(&pq(SearchCategory::General), &[], &|hit| {
                hit.url.contains("bing")
            })
            .await
            .unwrap();
        assert_eq!(answer.served_by, ["bing"]);
        assert_eq!(r.members[0].requests.load(Ordering::Relaxed), 1);
        assert_eq!(r.members[2].requests.load(Ordering::Relaxed), 0);
    }
    #[tokio::test]
    async fn empty_response_does_not_mask_failed_engine() {
        let mut members = travel_fakes([0, 0, 0]);
        members[1].fail_with = Some("HTTP 500");
        let r = fake_rotator(members, 0);
        let err = r
            .search_filtered(&pq(SearchCategory::General), &[], &|_| false)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, PirganoError::IncompleteSearch(_)));
        assert!(err.to_string().contains("HTTP 500"));
    }
    #[test]
    fn filter_before_truncation_and_fusion() {
        let hits = vec![
            hit("https://unrelated.example/"),
            hit("https://wanted.example/1"),
            hit("https://wanted.example/2"),
        ];
        let filtered =
            check_scope(hits, Some(&|h| h.url.starts_with("https://wanted.")), 1).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].url, "https://wanted.example/1");
    }

    #[tokio::test]
    async fn stalled_scoped_engine_leaves_time_for_another_index() {
        let mut members = travel_fakes([0, 0, 0]);
        members[0].stall = true;
        let r = fake_rotator(members, 0);
        let mut q = pq(SearchCategory::General);
        q.deadline = Some(Instant::now() + Duration::from_millis(450));
        let answer = r.search_filtered(&q, &[], &|_| true).await.unwrap();
        assert_eq!(answer.served_by, ["bing"]);
        assert_eq!(r.members[2].requests.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn expired_scope_does_not_send_requests() {
        let r = fake_rotator(travel_fakes([0, 0, 0]), 0);
        let mut q = pq(SearchCategory::General);
        q.deadline = Some(Instant::now());
        assert!(r.search_filtered(&q, &[], &|_| true).await.is_err());
        assert!(
            r.members
                .iter()
                .all(|member| member.requests.load(Ordering::Relaxed) == 0)
        );
    }
    #[tokio::test]
    async fn partial_empty_search_explains_which_index_was_cooling() {
        let mut members = travel_fakes([0, 0, 0]);
        members[0].cooling = true;
        let r = fake_rotator(members, 0);
        let err = r
            .search_filtered(&pq(SearchCategory::General), &[], &|_| false)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Incomplete search") && msg.contains("duckduckgo (cooldown active)"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn regular_web_search_honours_excluded_indexes_too() {
        let r = fake_rotator(travel_fakes([0, 0, 0]), 0);
        let group = ProviderGroup {
            social: crate::providers::social::Batch::new(&[], &["DuckDuckGo".into()]),
            ..Default::default()
        };
        let result = r
            .search_grouped(&pq(SearchCategory::General), &group)
            .await
            .unwrap();
        assert_eq!(result.served_by, ["bing"]);
        assert_eq!(r.members[0].requests.load(Ordering::Relaxed), 0);
    }
    #[tokio::test]
    async fn scoped_blocks_are_partial_only_if_an_index_answered() {
        for all_blocked in [false, true] {
            let mut members = travel_fakes([0, 0, 0]);
            for member in members.iter_mut().take(if all_blocked { 3 } else { 1 }) {
                member.fail_with = Some("blocked HTTP 202");
            }
            let r = fake_rotator(members, 0);
            let error = r
                .search_filtered(&pq(SearchCategory::General), &[], &|_| false)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("blocked HTTP 202"));
            assert_eq!(
                matches!(error, PirganoError::IncompleteSearch(_)),
                !all_blocked
            );
        }
    }
}
