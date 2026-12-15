//! Per-host slowdown after 429/503, layered on the user's quota: it only ever adds delay.

use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

/// Longest cooldown worth sleeping through. Longer ones are reported to the caller instead.
pub(super) const MAX_WAIT: Duration = Duration::from_secs(30);
/// Upper bound for a server-provided `Retry-After`.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(86_400);
/// A slowdown is dropped after this long without a new throttling response.
const FORGET_AFTER: Duration = Duration::from_secs(300);
const MAX_HOSTS: usize = 1_024;

#[derive(Default)]
struct State {
    /// Extra spacing between request starts. Zero while the host is healthy.
    interval: Duration,
    blocked_until: Option<Instant>,
    last_start: Option<Instant>,
    throttled_at: Option<Instant>,
    status: u16,
}

impl State {
    fn cooldown(&self, now: Instant) -> Duration {
        self.blocked_until
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }

    /// Whether the host still has a cooldown or a recent slowdown.
    fn remembered(&self, now: Instant) -> bool {
        !self.cooldown(now).is_zero()
            || (!self.interval.is_zero()
                && self
                    .throttled_at
                    .is_some_and(|t| now.saturating_duration_since(t) < FORGET_AFTER))
    }

    fn ready_at(&mut self, now: Instant) -> Instant {
        if self.cooldown(now).is_zero()
            && self
                .throttled_at
                .is_some_and(|t| now.saturating_duration_since(t) >= FORGET_AFTER)
        {
            self.interval = Duration::ZERO;
        }
        let spaced = self.last_start.map_or(now, |t| t + self.interval);
        spaced.max(now + self.cooldown(now))
    }

    fn observe(
        &mut self,
        sent: Instant,
        now: Instant,
        status: u16,
        retry_after: Option<Duration>,
        period: Duration,
    ) {
        // Requests already in flight when the host was throttled say nothing new.
        let fresh = self.throttled_at.is_none_or(|t| sent > t);
        if matches!(status, 429 | 503) {
            if fresh {
                let floor = (period * 2).max(Duration::from_secs(1));
                self.interval = (self.interval * 2).max(floor).min(MAX_WAIT);
                self.throttled_at = Some(now);
            }
            self.status = status;
            let until = now + retry_after.unwrap_or(self.interval);
            self.blocked_until = self.blocked_until.max(Some(until));
        } else if status < 500 && fresh {
            self.interval = self.interval * 3 / 4;
            if self.interval < period {
                self.interval = Duration::ZERO;
            }
        }
    }
}

#[derive(Default)]
struct Slot {
    /// FIFO turnstile, so that concurrent callers cannot all start at once.
    turn: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

impl Slot {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Proof that a request was allowed to start. Hand it back with the response status.
pub(super) struct Ticket {
    slot: Arc<Slot>,
    sent: Instant,
}

#[derive(Debug)]
pub(super) struct Refused {
    pub status: u16,
    pub wait: Duration,
}

#[derive(Clone)]
pub(super) struct Pacer {
    slots: Arc<Mutex<HashMap<String, Arc<Slot>>>>,
    /// The quota's replenishment period.
    period: Duration,
}

impl Pacer {
    pub fn new(period: Duration) -> Self {
        Self {
            slots: Arc::default(),
            period,
        }
    }

    fn slot(&self, host: &str) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if slots.len() >= MAX_HOSTS && !slots.contains_key(host) {
            let now = Instant::now();
            slots.retain(|_, slot| Arc::strong_count(slot) > 1 || slot.state().remembered(now));
        }
        slots.entry(host.to_owned()).or_default().clone()
    }

    /// Sleep through a short cooldown. Call before taking a global concurrency permit.
    pub async fn cooled(&self, host: &str) {
        let slot = self.slot(host);
        loop {
            let now = Instant::now();
            let wait = slot.state().cooldown(now);
            if wait.is_zero() || wait > MAX_WAIT {
                return;
            }
            sleep_until(now + wait).await;
        }
    }

    /// Wait for the host's slowdown and then for `quota`. A long cooldown is refused without
    /// polling `quota`, so it consumes none of the user's allowance.
    pub async fn acquire(
        &self,
        host: &str,
        quota: impl Future<Output = ()>,
    ) -> Result<Ticket, Refused> {
        let slot = self.slot(host);
        Self::refuse_long(&slot)?;
        let turn = slot.turn.lock().await;
        Self::wait_ready(&slot).await?;
        quota.await;
        // A response may have throttled the host while we waited for quota.
        Self::wait_ready(&slot).await?;
        let sent = Instant::now();
        slot.state().last_start = Some(sent);
        drop(turn);
        Ok(Ticket { slot, sent })
    }

    fn refuse_long(slot: &Slot) -> Result<(), Refused> {
        let state = slot.state();
        let wait = state.cooldown(Instant::now());
        if wait > MAX_WAIT {
            return Err(Refused {
                status: state.status,
                wait,
            });
        }
        Ok(())
    }

    async fn wait_ready(slot: &Slot) -> Result<(), Refused> {
        loop {
            Self::refuse_long(slot)?;
            let now = Instant::now();
            let at = slot.state().ready_at(now);
            if at <= now {
                return Ok(());
            }
            sleep_until(at).await;
        }
    }

    pub fn observe(&self, ticket: Ticket, status: u16, retry_after: Option<&str>) {
        let retry_after = retry_after.and_then(|v| parse_retry_after(v, Utc::now()));
        ticket.slot.state().observe(
            ticket.sent,
            Instant::now(),
            status,
            retry_after,
            self.period,
        );
    }
}

/// `Retry-After` as delay-seconds or an HTTP date (IMF-fixdate).
fn parse_retry_after(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    retry_after_duration(value, now).map(|d| d.min(MAX_RETRY_AFTER))
}

/// Parse an HTTP Retry-After value before applying client-specific wait limits.
pub fn retry_after_duration(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        let secs = value.parse().unwrap_or(u64::MAX);
        return Some(Duration::from_secs(secs));
    }
    let date = DateTime::parse_from_rfc2822(value).ok()?;
    let wait = (date.with_timezone(&Utc) - now)
        .to_std()
        .unwrap_or_default();
    Some(wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: Duration = Duration::from_millis(500);

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn parses_retry_after() {
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let parse = |v| parse_retry_after(v, now);
        assert_eq!(parse(" 120 "), Some(secs(120)));
        assert_eq!(parse("Thu, 01 Jan 2026 00:00:10 GMT"), Some(secs(10)));
        assert_eq!(parse("Wed, 31 Dec 2025 23:59:00 GMT"), Some(Duration::ZERO));
        assert_eq!(parse("99999999999999999999999"), Some(MAX_RETRY_AFTER));
        for bad in ["", "-1", "1.5", "soon"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn slows_down_once_per_episode_and_recovers() {
        let mut s = State::default();
        let t = Instant::now();
        s.observe(t, t + secs(1), 429, None, PERIOD);
        assert_eq!(s.interval, secs(1));
        assert_eq!(s.cooldown(t + secs(1)), secs(1));
        // Sent before the first 429: no further escalation, but its longer delay counts.
        s.observe(t, t + secs(1), 429, Some(secs(5)), PERIOD);
        assert_eq!(s.interval, secs(1));
        assert_eq!(s.cooldown(t + secs(1)), secs(5));

        s.observe(t + secs(6), t + secs(6), 503, Some(Duration::ZERO), PERIOD);
        assert_eq!(s.interval, secs(2));
        // A shorter delay never shortens a cooldown.
        assert_eq!(s.cooldown(t + secs(5)), secs(1));

        let mut successes = 0;
        while !s.interval.is_zero() {
            successes += 1;
            s.observe(t + secs(6 + successes), t, 200, None, PERIOD);
            assert!(successes < 20);
        }
        assert!(successes > 1, "recovery must be gradual");
    }

    #[test]
    fn forgets_an_old_slowdown() {
        let mut s = State::default();
        let t = Instant::now();
        s.observe(t, t, 429, None, PERIOD);
        s.last_start = Some(t + FORGET_AFTER);
        assert_eq!(s.ready_at(t + FORGET_AFTER), t + FORGET_AFTER);
    }

    #[tokio::test]
    async fn long_cooldown_is_refused_without_spending_quota() {
        let pacer = Pacer::new(PERIOD);
        let ticket = pacer.acquire("a.example", async {}).await.unwrap();
        pacer.observe(ticket, 429, Some("120"));
        let refused = pacer
            .acquire("a.example", async { panic!("quota polled") })
            .await
            .err()
            .unwrap();
        assert_eq!(refused.status, 429);
        assert!(refused.wait > MAX_WAIT);
        assert!(pacer.acquire("b.example", async {}).await.is_ok());
    }
}
