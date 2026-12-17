//! One turn per platform. The lock spans policy lookup, page read and cache publication.
//! The OS drops it on cancellation or process exit; cooldowns use wall time across restarts.
use super::{PirganoError, Result, Site};
use chrono::Utc;
use pirgano_fetch::CacheStore;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

// Do not persist malformed/overflowing Retry-After values indefinitely.
const MAX_PAUSE_MS: i64 = 7 * 86_400_000;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Schedule {
    next_ms: i64,
    failures: u32,
}

impl Schedule {
    fn failed(&mut self, now: i64, status: u16, retry: Option<Duration>) {
        let base = if matches!(status, 403 | 429) {
            30_000
        } else {
            2_000
        };
        let delay = (base << self.failures.min(10)).min(15 * 60_000);
        self.failures = self.failures.saturating_add(1);
        let requested = retry.map_or(0, |v| i64::try_from(v.as_millis()).unwrap_or(i64::MAX));
        self.next_ms = self
            .next_ms
            .max(now.saturating_add(requested.max(delay).min(MAX_PAUSE_MS)));
    }
}

pub(super) struct Gate {
    pub cache: CacheStore,
    pub token: String,
    turn: Mutex<Schedule>,
}

pub(super) struct Turn<'a> {
    state: MutexGuard<'a, Schedule>,
    // Keep the lock inode stable while atomically replacing its sibling state file.
    lock: Option<(File, PathBuf)>,
}

impl Gate {
    pub fn new(cache: CacheStore, user_agent: &str) -> Self {
        let token = user_agent
            .split(['/', ' '])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("pirgano");
        Self {
            cache,
            token: token.to_owned(),
            turn: Mutex::default(),
        }
    }

    pub async fn enter(&self, site: Site) -> Result<Turn<'_>> {
        self.enter_key(site.name()).await
    }

    pub(super) async fn enter_key(&self, key: &str) -> Result<Turn<'_>> {
        let mut state = self.turn.lock().await;
        let mut lock = None;
        if let Some(dir) = self.cache.pacing_directory() {
            let f = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(dir.join(format!("social-{key}.lock")))?;
            loop {
                match f.try_lock() {
                    Ok(()) => break,
                    Err(TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(25)).await
                    }
                    Err(TryLockError::Error(e)) => return Err(e.into()),
                }
            }
            let path = dir.join(format!("social-{key}.json"));
            let mut bytes = Vec::new();
            match File::open(&path) {
                Ok(reader) => reader.take(512).read_to_end(&mut bytes)?,
                // Older versions wrote the schedule into the lock itself.
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    (&f).take(512).read_to_end(&mut bytes)?
                }
                Err(e) => return Err(e.into()),
            };
            if !bytes.is_empty() {
                match serde_json::from_slice::<Schedule>(&bytes) {
                    Ok(mut saved) => {
                        let max = Utc::now().timestamp_millis() + MAX_PAUSE_MS;
                        if saved.next_ms > max {
                            saved.next_ms = max;
                            persist(&path, &saved)?;
                        }
                        *state = saved;
                    }
                    Err(e) => {
                        tracing::warn!(%e, "Repairing unreadable social cooldown");
                        state.failed(Utc::now().timestamp_millis(), 0, None);
                        persist(&path, &state)?;
                    }
                }
            }
            lock = Some((f, path));
        }
        Ok(Turn { state, lock })
    }
}

fn persist(path: &std::path::Path, state: &Schedule) -> Result<()> {
    let bytes = serde_json::to_vec(state).map_err(|e| PirganoError::Cache(e.to_string()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

impl Turn<'_> {
    fn save(&self) -> Result<()> {
        if let Some((_, path)) = &self.lock {
            persist(path, &self.state)?;
        }
        Ok(())
    }

    pub async fn before(&mut self) -> Result<()> {
        let wait = self
            .state
            .next_ms
            .saturating_sub(Utc::now().timestamp_millis());
        if wait > 0 {
            // The failure streak controls backoff, not spacing after a completed pause.
            if wait > 1_000 {
                return Err(PirganoError::Http(format!(
                    "paced: cooldown, retry in {} s",
                    (wait as u64).div_ceil(1000)
                )));
            }
            tokio::time::sleep(Duration::from_millis(wait as u64)).await;
        }
        self.state.next_ms = Utc::now().timestamp_millis() + 1_000;
        self.save()
    }

    pub fn failed(&mut self, status: u16, retry: Option<Duration>) -> Result<()> {
        self.state
            .failed(Utc::now().timestamp_millis(), status, retry);
        self.save()
    }

    pub fn success(&mut self) -> Result<()> {
        if self.state.failures != 0 {
            self.state.failures = 0;
            self.save()?;
        }
        Ok(())
    }
}

#[test]
fn exponential_wait_and_server_minimum() {
    let mut s = Schedule::default();
    s.failed(0, 429, None);
    assert_eq!(s.next_ms, 30_000);
    s.failed(30_000, 429, None);
    assert_eq!(s.next_ms, 90_000);
    s.failed(90_000, 503, Some(Duration::from_secs(1200)));
    assert_eq!(s.next_ms, 1_290_000);
    s.failed(1_290_000, 429, Some(Duration::MAX));
    assert_eq!(s.next_ms, 1_290_000 + MAX_PAUSE_MS);
}

#[tokio::test]
async fn corrupt_state_recovers_and_previous_failure_allows_spacing() {
    let dir = std::env::temp_dir().join(format!(
        "pirgano-gate-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let gate = Gate::new(CacheStore::open(&dir).unwrap(), "pirgano");
    std::fs::write(dir.join("social-youtube.lock"), b"{").unwrap();
    {
        let mut turn = gate.enter(Site::Youtube).await.unwrap();
        assert_eq!(turn.state.failures, 1);
        turn.state.next_ms = 0;
        turn.before().await.unwrap();
        turn.before().await.unwrap();
        turn.success().unwrap();
    }
    assert_eq!(gate.enter(Site::Youtube).await.unwrap().state.failures, 0);
    drop(gate);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn separate_profile_indexes_share_only_the_request_schedule() {
    let dir = std::env::temp_dir().join(format!(
        "pirgano-profiles-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    {
        let gate = |name: &str| {
            Gate::new(
                CacheStore::open(&dir.join(name))
                    .unwrap()
                    .with_pacing_directory(dir.clone()),
                "pirgano",
            )
        };
        let a = gate("a");
        let b = gate("b");
        a.cache.put_kv("private", "data", 60).await;
        a.enter(Site::Tiktok)
            .await
            .unwrap()
            .failed(429, None)
            .unwrap();
        assert!(b.cache.get_kv("private").await.is_none());
        assert!(b.enter(Site::Tiktok).await.unwrap().before().await.is_err());
        // Each platform has its own gate and in-memory schedule, as in register().
        let youtube = Gate::new(b.cache.clone(), "pirgano");
        assert!(
            youtube
                .enter(Site::Youtube)
                .await
                .unwrap()
                .before()
                .await
                .is_ok()
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
