use bench_documents::bench::{runtime_env, write_runtime_config};
use bench_documents::fixtures::{Fixtures, default_fixtures_dir, load_fixtures, verify_reference};
use bench_documents::server::FixtureServer;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

pub type Result<T> = std::result::Result<T, String>;

pub const BOE_ORIGIN: &str = "https://www.boe.es";
pub const PROJECT_DIR: &str = env!("CARGO_MANIFEST_DIR");

pub fn project_root() -> PathBuf {
    PathBuf::from(PROJECT_DIR)
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_fixtures() -> PathBuf {
    default_fixtures_dir(&project_root())
}

pub fn default_recipe() -> PathBuf {
    let beside_executable = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|parent| parent.join("boe.toml")));
    if let Some(path) = beside_executable
        && path.is_file()
    {
        return path;
    }
    let manifest = PathBuf::from(PROJECT_DIR).join("boe.toml");
    if manifest.is_file() {
        return manifest;
    }
    PathBuf::from("examples").join("canarias").join("boe.toml")
}

pub fn resolve_recipe(explicit: Option<&Path>) -> Result<PathBuf> {
    let path = explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(default_recipe);
    if !path.is_file() {
        return Err(format!("recipe not found: {}", path.display()));
    }
    Ok(fs::canonicalize(&path).unwrap_or(path))
}

pub struct OfflineFixtures {
    pub fixtures: Fixtures,
    pub project_root: PathBuf,
    server: FixtureServer,
    pub base: String,
    pub config: PathBuf,
    pub env: HashMap<String, String>,
    _temp: tempfile::TempDir,
}

impl OfflineFixtures {
    pub fn open(explicit: Option<&Path>) -> Result<Self> {
        let root = project_root();
        let fixtures_dir = match explicit {
            Some(path) if !path.as_os_str().is_empty() => path.to_path_buf(),
            _ => default_fixtures_dir(&root),
        };
        let fixtures = load_fixtures(&fixtures_dir, &root, None, true)?;
        verify_reference(&fixtures)?;
        let server = FixtureServer::new(&fixtures)?;
        server.start();
        let temp = tempfile::Builder::new()
            .prefix("canarias-boe-")
            .tempdir()
            .map_err(|error| format!("cannot create runtime directory: {error}"))?;
        let home = temp.path().join("home");
        fs::create_dir_all(home.join(".cache"))
            .and_then(|_| fs::create_dir_all(home.join(".config")))
            .map_err(|error| format!("cannot create runtime home: {error}"))?;
        let config = write_runtime_config(temp.path())?;
        let env = runtime_env(&home, temp.path());
        let base = server.base();
        Ok(Self {
            fixtures,
            project_root: root,
            server,
            base,
            config,
            env,
            _temp: temp,
        })
    }

    pub fn request_counts(&self) -> std::collections::BTreeMap<String, u64> {
        self.server.request_counts()
    }
}

pub fn resolve_program(path: &Path) -> PathBuf {
    if path.is_file() {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

pub fn tail_chars(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    text.chars().skip(total - limit).collect()
}

pub struct CommandOutput {
    pub seconds: f64,
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

pub fn run_subprocess(
    program: &Path,
    args: &[OsString],
    cwd: Option<&Path>,
    env: Option<&HashMap<String, String>>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<CommandOutput> {
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    if let Some(env) = env {
        command.env_clear().envs(env);
    }
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot spawn {}: {error}", program.display()))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_handle = thread::spawn(move || {
        let mut data = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut data);
        }
        data
    });
    let stderr_handle = thread::spawn(move || {
        let mut data = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut data);
        }
        data
    });
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => break None,
        }
    };
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    let seconds = started.elapsed().as_secs_f64();
    let returncode = status.and_then(|value| value.code()).unwrap_or(-1);
    Ok(CommandOutput {
        seconds,
        returncode,
        stdout,
        stderr,
        timed_out,
    })
}

pub fn is_boe_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority != "www.boe.es" {
        return false;
    }
    Url::parse(url)
        .map(|parsed| parsed.host_str() == Some("www.boe.es"))
        .unwrap_or(false)
}

pub fn logical_url(path_and_query: &str) -> String {
    if path_and_query.starts_with('/') {
        format!("{BOE_ORIGIN}{path_and_query}")
    } else {
        format!("{BOE_ORIGIN}/{path_and_query}")
    }
}

pub fn mapped_fetch_url(logical: &str, base: Option<&str>) -> Result<String> {
    if !is_boe_url(logical) {
        return Err(format!("Outside BOE: {logical}"));
    }
    let Some(base) = base else {
        return Ok(logical.to_string());
    };
    let parsed = Url::parse(logical).map_err(|error| format!("invalid URL {logical}: {error}"))?;
    let mut out = base.trim_end_matches('/').to_string();
    out.push_str(parsed.path());
    if let Some(query) = parsed.query() {
        out.push('?');
        out.push_str(query);
    }
    Ok(out)
}

pub fn join_url(base: &str, reference: &str) -> Result<String> {
    let base = Url::parse(base).map_err(|error| format!("invalid base URL {base}: {error}"))?;
    base.join(reference)
        .map(|url| url.to_string())
        .map_err(|error| format!("invalid URL {reference}: {error}"))
}
