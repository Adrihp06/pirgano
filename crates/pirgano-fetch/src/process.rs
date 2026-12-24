//! What the processes that read PDFs and HTML have in common: they are this same executable.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

static EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();

/// Same stack as the threads that read in the main process.
pub(crate) const STACK: usize = 8 << 20;

/// Library folders of unusual installations, and what Windows needs to load its own.
#[cfg(not(windows))]
const ENV: &[&str] = &[
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];
#[cfg(windows)]
const ENV: &[&str] = &["SystemRoot", "PATH"];

/// Makes this executable the one that [`command`] starts.
pub(crate) fn remember_executable() {
    // This name still works after an upgrade replaces the file under a running server.
    #[cfg(target_os = "linux")]
    let exe = std::io::Result::Ok(PathBuf::from("/proc/self/exe"));
    #[cfg(not(target_os = "linux"))]
    let exe = std::env::current_exe();
    match exe {
        Ok(exe) => {
            let _ = EXECUTABLE.set(exe);
        }
        Err(error) => tracing::warn!(%error, "pages will be read without isolation"),
    }
}

/// `None` in programs that never called [`crate::init_process`].
pub(crate) fn command(kind: &str) -> Option<Command> {
    let mut command = Command::new(EXECUTABLE.get()?);
    command.arg(kind).env_clear();
    // Only what the system may need to start it. The rest can hold credentials.
    for name in ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    Some(command)
}

/// Called by a child on itself, with the most address space that it may use. Failing to set a
/// limit only means not having it. Windows has none of these.
#[cfg_attr(not(unix), allow(unused_variables))]
pub(crate) fn restrict(memory: u64) {
    #[cfg(unix)]
    for (resource, value) in [
        (libc::RLIMIT_AS, memory as libc::rlim_t),
        (libc::RLIMIT_CORE, 0),
    ] {
        let limit = libc::rlimit {
            rlim_cur: value,
            rlim_max: value,
        };
        // SAFETY: a plain system call with a valid pointer.
        unsafe { libc::setrlimit(resource, &limit) };
    }
    // Covers systems that send core dumps to a program, whatever RLIMIT_CORE says.
    #[cfg(target_os = "linux")]
    // SAFETY: a plain system call without pointers.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0 as libc::c_ulong);
    }
}
