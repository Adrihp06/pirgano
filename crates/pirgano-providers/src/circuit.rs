use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct BreakerEntry {
    consecutive_failures: u32,
    open_until: Option<Instant>,
    probe_active: bool,
    generation: u64,
}

impl BreakerEntry {
    fn available(&self) -> bool {
        !self.probe_active && self.open_until.is_none_or(|until| Instant::now() >= until)
    }
}

/// A half-open probe is exclusive. Dropping its future (deadline, consumer
/// disconnect, or a paced provider) frees the slot without counting a failure.
pub(crate) struct Attempt<'a> {
    breaker: &'a CircuitBreaker,
    pub(crate) name: &'a str,
    generation: u64,
    probe: bool,
}

impl Attempt<'_> {
    pub(crate) fn success(&self) {
        self.breaker
            .record(self.name, Some(self.generation), Outcome::Success);
    }

    pub(crate) fn failure(&self, immediate: bool) {
        self.breaker.record(
            self.name,
            Some(self.generation),
            Outcome::Failure { immediate },
        );
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.probe
            && let Some(entry) = self.breaker.state().get_mut(self.name)
            && entry.generation == self.generation
        {
            entry.probe_active = false;
        }
    }
}

enum Outcome {
    Success,
    Failure { immediate: bool },
}

pub struct CircuitBreaker {
    threshold: u32,
    cooldown: Duration,
    state: Mutex<HashMap<String, BreakerEntry>>,
}

impl CircuitBreaker {
    pub fn new(threshold: u32, cooldown_secs: u64) -> Self {
        Self {
            threshold: threshold.max(1),
            cooldown: Duration::from_secs(cooldown_secs.max(5)),
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Entries are always complete: a panic elsewhere must not silence every provider.
    fn state(&self) -> MutexGuard<'_, HashMap<String, BreakerEntry>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Health checks must not consume the next probe.
    pub fn allow(&self, provider: &str) -> bool {
        self.state()
            .get(provider)
            .is_none_or(BreakerEntry::available)
    }

    pub(crate) fn try_acquire<'a>(&'a self, name: &'a str) -> Option<Attempt<'a>> {
        let mut map = self.state();
        let (generation, probe) = if let Some(entry) = map.get_mut(name) {
            if !entry.available() {
                return None;
            }
            entry.probe_active = entry.open_until.is_some();
            (entry.generation, entry.probe_active)
        } else {
            (0, false)
        };
        Some(Attempt {
            breaker: self,
            name,
            generation,
            probe,
        })
    }

    pub fn record_success(&self, provider: &str) {
        self.record(provider, None, Outcome::Success);
    }

    pub fn record_failure(&self, provider: &str) {
        self.record(provider, None, Outcome::Failure { immediate: false });
    }

    pub fn trip_immediately(&self, provider: &str) {
        self.record(provider, None, Outcome::Failure { immediate: true });
    }

    fn record(&self, provider: &str, generation: Option<u64>, outcome: Outcome) {
        let mut map = self.state();
        if matches!(outcome, Outcome::Success) && !map.contains_key(provider) {
            return;
        }
        let entry = map.entry(provider.to_owned()).or_default();
        if generation.is_some_and(|id| id != entry.generation) {
            return; // A late answer may not erase or extend a newer cooldown.
        }
        match outcome {
            Outcome::Success => {
                if entry.open_until.take().is_some() {
                    entry.generation = entry.generation.wrapping_add(1);
                }
                entry.consecutive_failures = 0;
            }
            Outcome::Failure { immediate } => {
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                if immediate
                    || entry.open_until.is_some()
                    || entry.consecutive_failures >= self.threshold
                {
                    entry.open_until = Some(Instant::now() + self.cooldown);
                    entry.generation = entry.generation.wrapping_add(1);
                }
            }
        }
        entry.probe_active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expire(cb: &CircuitBreaker) {
        cb.state
            .lock()
            .unwrap()
            .get_mut("source")
            .unwrap()
            .open_until = Some(Instant::now());
    }

    #[test]
    fn one_probe_survives_cancellation_and_health_checks() {
        let cb = CircuitBreaker::new(4, 30);
        cb.trip_immediately("source");
        expire(&cb);
        assert!(cb.allow("source"));
        let probe = cb.try_acquire("source").unwrap();
        assert!(cb.try_acquire("source").is_none());
        assert!(!cb.allow("source"));
        assert!(cb.try_acquire("other").is_some());
        drop(probe);
        cb.try_acquire("source").unwrap().failure(false);
        assert!(!cb.allow("source"));
        expire(&cb);
        cb.try_acquire("source").unwrap().success();
        assert!(cb.allow("source"));
        assert!(cb.try_acquire("source").is_some());
    }

    #[test]
    fn late_calls_cannot_close_a_new_cooldown_or_reopen_a_recovered_service() {
        let cb = CircuitBreaker::new(1, 30);
        let old = cb.try_acquire("source").unwrap();
        let other = cb.try_acquire("source").unwrap();
        cb.try_acquire("source").unwrap().failure(true);
        old.success();
        assert!(!cb.allow("source"));
        expire(&cb);
        cb.try_acquire("source").unwrap().success();
        other.failure(false);
        assert!(cb.allow("source"));
    }

    #[test]
    fn a_panic_elsewhere_does_not_silence_the_providers() {
        let cb = CircuitBreaker::new(1, 30);
        std::thread::scope(|scope| {
            let broken = scope.spawn(|| {
                let _state = cb.state();
                panic!("while holding the lock")
            });
            assert!(broken.join().is_err());
        });
        assert!(cb.state.is_poisoned() && cb.allow("source"));
        cb.try_acquire("source").unwrap().failure(false);
        assert!(!cb.allow("source"));
    }

    #[test]
    fn opens_after_threshold_and_recovers_on_success() {
        let cb = CircuitBreaker::new(2, 60);
        assert!(cb.allow("marginalia"));
        cb.record_failure("marginalia");
        assert!(cb.allow("marginalia"));
        cb.record_failure("marginalia");
        assert!(!cb.allow("marginalia"));
        cb.record_success("marginalia");
        assert!(cb.allow("marginalia"));
    }
}
