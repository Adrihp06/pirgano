mod common;

use common::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
#[cfg(feature = "web-engines")]
use std::{process::Stdio, thread};

const TIMEOUT: Duration = Duration::from_secs(20);

fn profile_env(cmd: &mut Command, root: &Path) {
    isolated_env(cmd, root);
    cmd.env("PIRGANO_CONFIG", root.join("not-a-config.toml"))
        .env("PIRGANO_CACHE_DIR", root.join("global"))
        .env("PIRGANO_ENABLE_WEB_ENGINES", "0");
}

fn profile_command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    profile_env(&mut cmd, root);
    cmd.args(args);
    cmd
}

fn setup(prefix: &str) -> TempDir {
    let tmp = TempDir::new(prefix);
    fs::write(tmp.path().join("not-a-config.toml"), "[invalid").unwrap();
    tmp
}

fn start_profile(root: &Path, name: &str, extra: &[&str]) -> McpClient {
    let mut cmd = profile_command(root, &[]);
    cmd.arg("--profile").arg(name).args(extra).arg("mcp");
    McpClient::start(&mut cmd, TIMEOUT)
        .unwrap_or_else(|error| panic!("starting profile {name} with {extra:?}: {error}"))
}

fn tools_for(root: &Path, name: &str, extra: &[&str]) -> BTreeSet<String> {
    let mut client = start_profile(root, name, extra);
    tool_names(&client.tools_list(TIMEOUT).unwrap())
}

fn cli_output(root: &Path, name: &str, args: &[&str]) -> Output {
    profile_command(root, &[])
        .arg("--profile")
        .arg(name)
        .args(args)
        .output()
        .expect("run pirgano profile command")
}

fn tools_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[cfg(feature = "scrape")]
#[test]
fn tenders_profile_exposes_only_scrape() {
    let tmp = setup("profiles-tenders");
    let root = tmp.path();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/profiles/tenders.toml");
    let path = path.to_str().unwrap();
    assert_eq!(
        tools_for(root, "tenders", &["-c", path]),
        tools_set(&["web_scrape"])
    );
}

#[cfg(all(feature = "web-engines", feature = "scrape"))]
#[test]
fn two_profiles_keep_tools_and_caches_separate() {
    let tmp = setup("profiles-two");
    let root = tmp.path();
    let mut pdf = start_profile(root, "pdf", &[]);
    let mut web = start_profile(root, "web", &[]);
    assert_eq!(
        tool_names(&pdf.tools_list(TIMEOUT).unwrap()),
        tools_set(&["web_scrape", "web_fetch"])
    );
    assert_eq!(
        tool_names(&web.tools_list(TIMEOUT).unwrap()),
        tools_set(&["web_search"])
    );
    assert!(
        pdf.call_tool("web_search", json!({"query": "test"}))
            .is_err()
    );
    assert!(
        web.call_tool("web_fetch", json!({"url": "https://example.org"}))
            .is_err()
    );
    assert!(
        web.call_tool("web_search", json!({"query": "test", "fetch_top": 2}))
            .is_err()
    );

    let mut paths = Vec::new();
    for name in ["web", "pdf"] {
        let output = cli_output(root, name, &["config"]);
        assert!(
            output.status.success(),
            "profile {name} config failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let cfg: Value = serde_json::from_slice(&output.stdout).unwrap();
        let key = format!("pirgano-{name}");
        assert!(
            cfg["mcpServers"].get(&key).is_some(),
            "missing {key} in {cfg}"
        );
        assert_eq!(cfg["keyless"], json!(true));
        let folder = PathBuf::from(cfg["cache_dir"].as_str().expect("cache_dir string"));
        assert!(
            folder.join("pirgano_cache.db").exists(),
            "missing cache db in {}",
            folder.display()
        );
        paths.push(folder);
    }
    assert_ne!(paths[0], paths[1]);
    assert!(!root.join("global").exists());
}

#[test]
fn profile_config_and_cache_are_isolated_from_environment() {
    let tmp = setup("profiles-isolation");
    let root = tmp.path();
    let mut fetch = start_profile(root, "fetch", &[]);
    let mut map = start_profile(root, "map", &[]);
    assert_eq!(
        tool_names(&fetch.tools_list(TIMEOUT).unwrap()),
        tools_set(&["web_fetch"])
    );
    assert_eq!(
        tool_names(&map.tools_list(TIMEOUT).unwrap()),
        tools_set(&["web_map"])
    );
    assert!(
        fetch
            .call_tool("web_map", json!({"domain": "example.org"}))
            .is_err()
    );
    assert!(
        map.call_tool("web_fetch", json!({"url": "https://example.org"}))
            .is_err()
    );

    let mut paths = Vec::new();
    for (name, tool) in [("fetch", "web_fetch"), ("map", "web_map")] {
        let output = cli_output(root, name, &["config"]);
        assert!(output.status.success());
        let cfg: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(cfg["profile"], json!(name));
        assert_eq!(cfg["keyless"], json!(true));
        assert_eq!(cfg["tools"], json!([tool]));
        assert!(cfg["mcpServers"].get(format!("pirgano-{name}")).is_some());
        let folder = PathBuf::from(cfg["cache_dir"].as_str().unwrap());
        assert!(folder.starts_with(root));
        assert!(!folder.starts_with(root.join("global")));
        assert!(folder.join("pirgano_cache.db").exists());
        paths.push(folder);
    }
    assert_ne!(paths[0], paths[1]);
    assert!(
        !root.join("global").exists(),
        "PIRGANO_CACHE_DIR must be ignored by explicit profiles"
    );
}

#[cfg(feature = "web-engines")]
#[test]
fn experimental_discovery_is_labelled_in_cli_and_mcp() {
    let tmp = setup("profiles-labels");
    let root = tmp.path();
    let output = cli_output(root, "web", &["search", "--help"]);
    assert!(output.status.success());
    let help_text = String::from_utf8_lossy(&output.stdout);
    let mut client = start_profile(root, "web", &[]);
    let tools = client.tools_list(TIMEOUT).unwrap();
    let search = tool_schema(&tools, "web_search");
    let domain_help = search["inputSchema"]["properties"]["allow_domains"]["description"]
        .as_str()
        .expect("allow_domains description");
    for text in [help_text.as_ref(), domain_help] {
        let lower = text.to_lowercase();
        for word in ["experimental", "people", "pages", "discussions"] {
            assert!(lower.contains(word), "{word:?} missing from {text}");
        }
    }
}

#[cfg(feature = "web-engines")]
#[test]
fn single_domain_search_rejects_invalid_scope() {
    let tmp = setup("profiles-scope");
    let root = tmp.path();
    let mut web = start_profile(root, "web", &[]);
    for (mode, domains) in [
        ("people", json!([])),
        ("discussions", json!([])),
        ("pages", json!(["a.example", "b.example"])),
        ("people", json!(["example.org OR site:elsewhere.example"])),
    ] {
        let text = web
            .call_tool(
                "web_search",
                json!({
                    "query": "gardening",
                    "providers": [mode],
                    "allow_domains": domains,
                }),
            )
            .unwrap();
        let response: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(response["results"], json!([]));
        let warnings = response["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            warnings.contains("allow_domains"),
            "missing allow_domains warning: {warnings}"
        );
    }
}

#[cfg(feature = "web-engines")]
#[test]
fn domain_and_engine_exclusions_apply_before_network() {
    let tmp = setup("profiles-exclusions");
    let root = tmp.path();
    let mut web = start_profile(root, "web", &[]);
    for (extra, expected) in [
        (json!({"deny_domains": ["example.org"]}), "allow_domains"),
        (
            json!({"exclude_providers": ["web_engines"]}),
            "excluded providers",
        ),
    ] {
        let mut arguments = json!({
            "query": "gardening",
            "providers": ["people"],
            "allow_domains": ["blog.example.org"],
        });
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let text = web.call_tool("web_search", arguments).unwrap();
        let response: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(response["results"], json!([]));
        let warnings = response["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            warnings.contains(expected),
            "missing {expected:?} warning: {warnings}"
        );
    }
}

#[test]
fn profile_validation_and_config_errors() {
    let tmp = setup("profiles-validation");
    let root = tmp.path();
    let conf = root.join("custom.toml");
    let conf_text = conf.to_str().unwrap();

    fs::write(&conf, "[profile]\nmodules = [\"map\"]\n").unwrap();
    assert_eq!(
        tools_for(root, "catalog", &["-c", conf_text]),
        tools_set(&["web_map"])
    );
    let output = cli_output(root, "catalog", &["-c", conf_text, "config"]);
    assert!(output.status.success());
    let cfg: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cfg["profile"], json!("catalog"));
    assert_eq!(cfg["keyless"], json!(true));
    assert!(PathBuf::from(cfg["cache_dir"].as_str().unwrap()).starts_with(root));
    assert!(!root.join("global").exists());

    let invalid_cases = [
        "[profile\nmodules = [\"map\"]\n",
        "[profile]\nmodules = [\"search_typo\"]\n",
        "[profile]\nmodules = []\n",
        "[profile]\nmodules = [\"map\", \"map\"]\n",
        "[profile]\nmodules = [\"map\"]\n[bogus]\n",
        "[profile]\nmodules = [\"map\"]\n[providers.web_engines]\nenabled = true\n",
    ];
    for (index, content) in invalid_cases.iter().enumerate() {
        fs::write(&conf, *content).unwrap();
        let output = cli_output(root, "catalog", &["-c", conf_text, "config"]);
        assert!(
            !output.status.success(),
            "invalid profile case {index} unexpectedly succeeded: {content}"
        );
        assert!(
            !output.stderr.is_empty(),
            "invalid profile case {index} should explain the error"
        );
    }

    let invalid = root.join("invalid.toml");
    fs::write(&invalid, "[fetch]\nper_domain_burst = 0\n").unwrap();
    let output = cli_output(root, "fetch", &["-c", invalid.to_str().unwrap(), "config"]);
    assert!(!output.status.success());
    assert!(!output.stderr.is_empty());

    let missing = root.join("missing.toml");
    let missing_text = missing.to_str().unwrap();
    for (name, args, needle) in [
        (
            "../escape",
            vec!["config"],
            "profile names use lowercase ASCII",
        ),
        ("unknownprofile", vec!["config"], "unknown profile"),
        (
            "catalog",
            vec!["-c", missing_text, "config"],
            "reading profile",
        ),
        ("", vec!["config"], "profile names use lowercase ASCII"),
    ] {
        let output = cli_output(root, name, &args);
        assert!(!output.status.success(), "profile {name:?} must fail");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(needle),
            "expected {needle:?} in stderr, got: {stderr}"
        );
    }
}

#[cfg(feature = "scrape")]
#[test]
fn custom_profile_modules_and_builtin_profiles() {
    let tmp = setup("profiles-custom");
    let root = tmp.path();
    let conf = root.join("custom.toml");
    let conf_text = conf.to_str().unwrap();
    fs::write(&conf, "[profile]\nmodules = [\"map\", \"scrape\"]\n").unwrap();
    assert_eq!(
        tools_for(root, "catalog", &["-c", conf_text]),
        tools_set(&["web_map", "web_scrape"])
    );
    assert_eq!(tools_for(root, "fetch", &[]), tools_set(&["web_fetch"]));
    assert_eq!(tools_for(root, "scrape", &[]), tools_set(&["web_scrape"]));
    assert_eq!(tools_for(root, "auto", &[]), tools_set(&["web_auto"]));
    assert_eq!(tools_for(root, "watch", &[]), tools_set(&["web_watch"]));
    assert!(!root.join("global").exists());
}

#[cfg(feature = "web-engines")]
#[test]
fn cli_denials_explain_disabled_profile_capabilities() {
    let tmp = setup("profiles-denials");
    let root = tmp.path();
    let mut cases: Vec<(&str, Vec<&str>)> = vec![
        ("web", vec!["fetch", "https://example.org"]),
        ("web", vec!["search", "test", "--fetch-top", "1"]),
        ("web", vec!["config", "enable", "bluesky"]),
        ("web", vec!["mcp", "--full"]),
    ];
    if cfg!(feature = "scrape") {
        cases.push(("pdf", vec!["search", "test"]));
        cases.push((
            "pdf",
            vec!["watch", "https://example.org", "--recipe", "unused.toml"],
        ));
        cases.push(("scrape", vec!["scrape", "https://example.org", "--auto"]));
    }
    for (name, args) in cases {
        let output = cli_output(root, name, &args);
        assert!(
            !output.status.success(),
            "profile {name} should deny {args:?}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("not enabled"),
            "expected 'not enabled' for {name} {args:?}, got: {stderr}"
        );
    }
}

#[cfg(feature = "web-engines")]
#[test]
fn profile_http_routes_are_scoped() {
    let tmp = setup("profiles-http");
    let root = tmp.path();
    let mut cases = vec![("web", "scrape", "search")];
    if cfg!(feature = "scrape") {
        cases.push(("pdf", "search", "scrape"));
    } else {
        cases.push(("fetch", "search", "fetch"));
    }
    for (name, disabled, enabled) in cases {
        let addr = format!("127.0.0.1:{}", free_port());
        let mut cmd = profile_command(root, &[]);
        cmd.arg("--profile")
            .arg(name)
            .arg("serve")
            .arg("--bind")
            .arg(&addr)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn().expect("start profile HTTP server");
        let mut guard = ChildGuard::new(child);
        let mut healthy = false;
        for _ in 0..100 {
            if guard.child_mut().try_wait().unwrap().is_some() {
                break;
            }
            if http_request(&addr, "GET", "/health", &[], &[]).ok() == Some(200) {
                healthy = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(healthy, "profile {name} did not become healthy on {addr}");
        for (route, expected) in [(disabled, 404), (enabled, 422), ("research", 404)] {
            let path = format!("/v1/{route}");
            let status = http_request(
                &addr,
                "POST",
                &path,
                &[("Content-Type", "application/json")],
                b"{}",
            )
            .unwrap_or_else(|e| panic!("profile {name} route {path} request failed: {e}"));
            assert_eq!(status, expected, "profile {name} route {path}");
        }
        drop(guard);
    }
}

#[test]
fn unicode_profile_name_is_rejected() {
    let tmp = setup("profiles-unicode");
    let root = tmp.path();
    let output = cli_output(root, "perfil-ñ", &["config"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("profile names use lowercase ASCII"),
        "{stderr}"
    );
}
