use crate::error::{Failure, Result};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();
static TIMEOUT_SECS: AtomicU64 = AtomicU64::new(0);
static SIGNAL_RECEIVED: AtomicI32 = AtomicI32::new(0);
extern "C" fn signal_handler(sig: libc::c_int) {
    SIGNAL_RECEIVED.store(sig, Ordering::SeqCst);
}

pub fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, signal_handler as *const () as usize);
        libc::signal(libc::SIGINT, signal_handler as *const () as usize);
    }
}

pub fn begin_run(timeout_secs: u64) {
    let _ = START.set(Instant::now());
    TIMEOUT_SECS.store(timeout_secs, Ordering::SeqCst);
}

pub fn apply_limit(kind: u32, value: libc::rlim_t) -> std::io::Result<()> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(kind, &mut current) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Never relax a stricter soft limit inherited from the launcher.
    let soft = value.min(current.rlim_cur);
    let new_limit = libc::rlimit {
        rlim_cur: soft,
        rlim_max: current.rlim_max,
    };
    if unsafe { libc::setrlimit(kind, &new_limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

pub fn check_signal() -> Result<()> {
    let sig = SIGNAL_RECEIVED.load(Ordering::SeqCst);
    if sig == 0 {
        return Ok(());
    }
    if sig == libc::SIGTERM {
        Err(Failure::interrupted_terminated())
    } else {
        Err(Failure::interrupted())
    }
}

pub fn check_control() -> Result<()> {
    check_signal()?;
    if let Some(start) = START.get() {
        let timeout = TIMEOUT_SECS.load(Ordering::SeqCst);
        if timeout > 0 && start.elapsed() >= Duration::from_secs(timeout) {
            return Err(Failure::limit("time limit reached"));
        }
    }
    Ok(())
}

pub fn timeout_remaining() -> Option<Duration> {
    let start = START.get()?;
    let timeout = TIMEOUT_SECS.load(Ordering::SeqCst);
    if timeout == 0 {
        return None;
    }
    let total = Duration::from_secs(timeout);
    let elapsed = start.elapsed();
    Some(total.saturating_sub(elapsed))
}
