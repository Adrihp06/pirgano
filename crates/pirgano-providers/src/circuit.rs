use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct BreakerEntry {
    consecutive_failures: u32,
    open_until: Option<Instant>,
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

    pub fn allow(&self, provider: &str) -> bool {
        let Ok(mut map) = self.state.lock() else {
            return true;
        };
        let Some(entry) = map.get_mut(provider) else {
            return true;
        };
        if let Some(until) = entry.open_until {
            if Instant::now() < until {
                return false;
            }
            // Half-open: let one probe through
            entry.open_until = None;
            entry.consecutive_failures = self.threshold.saturating_sub(1);
        }
        true
    }

    pub fn record_success(&self, provider: &str) {
        if let Ok(mut map) = self.state.lock() {
            map.remove(provider);
        }
    }

    pub fn record_failure(&self, provider: &str) {
        if let Ok(mut map) = self.state.lock() {
            let entry = map.entry(provider.to_string()).or_default();
            entry.consecutive_failures += 1;
            if entry.consecutive_failures >= self.threshold {
                entry.open_until = Some(Instant::now() + self.cooldown);
            }
        }
    }

    pub fn trip_immediately(&self, provider: &str) {
        if let Ok(mut map) = self.state.lock() {
            let entry = map.entry(provider.to_string()).or_default();
            entry.consecutive_failures = self.threshold;
            entry.open_until = Some(Instant::now() + self.cooldown);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
