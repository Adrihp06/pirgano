#![cfg(feature = "mcp")]

#[path = "../../pirgano/tests/common/process.rs"]
mod process;
use process::{McpClient, TempDir, isolated_env, tool_names};
use std::{process::Command, time::Duration};

#[test]
fn document_executable_exposes_scrape_and_auto() {
    let tmp = TempDir::new("profiles-doc");
    let config = tmp.path().join("not-a-config.toml");
    std::fs::write(&config, "[invalid").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pirgano-doc"));
    isolated_env(&mut cmd, tmp.path());
    cmd.env("PIRGANO_CONFIG", config)
        .env("PIRGANO_CACHE_DIR", tmp.path().join("global"))
        .env("PIRGANO_ENABLE_WEB_ENGINES", "0")
        .arg("mcp");
    let timeout = Duration::from_secs(20);
    let mut client = McpClient::start(&mut cmd, timeout).expect("start pirgano-doc mcp");
    let tools = client.tools_list(timeout).unwrap();
    assert_eq!(
        tool_names(&tools),
        ["web_scrape".to_string(), "web_auto".to_string()].into()
    );
    assert!(
        client
            .call_tool("web_auto", serde_json::json!({"url": "http://127.0.0.1/"}))
            .is_err(),
        "web_auto must reject loopback without explicit permission"
    );
}
