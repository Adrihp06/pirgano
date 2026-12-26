mod common;

use common::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
#[cfg(feature = "scrape")]
use std::fs;
use std::path::Path;
use std::process::Command;
#[cfg(feature = "scrape")]
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);

fn agent_command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    cmd.env("PIRGANO_KEYLESS", "1");
    cmd.args(args);
    cmd
}

fn start_mcp(root: &Path, args: &[&str]) -> McpClient {
    let mut cmd = agent_command(root, args);
    McpClient::start(&mut cmd, TIMEOUT)
        .unwrap_or_else(|error| panic!("starting MCP with {args:?}: {error}"))
}

#[test]
fn versioned_documents_contract_across_mcp_cli_and_http() {
    use std::{process::Stdio, thread};
    let tmp = TempDir::new("public-documents-contract");
    let root = tmp.path();
    // Literal loopback must be rejected before making any connection in all interfaces.
    let req = json!({"urls":["http://127.0.0.1/"],"max_documents":1});
    let body = serde_json::to_string(&req).unwrap();
    let check = |out: &str| {
        let result: Value = serde_json::from_str(out).expect("versioned document JSON");
        assert_eq!(result["schema"], "pirgano.documents/v1");
        assert_eq!(result["documents"][0]["page"]["reason"], "ssrf_blocked");
        assert!(result["documents"][0]["page"]["http"]["initial_status"].is_null());
        assert!(result["timings"]["first_evidence_ready_ms"].is_null());
    };
    for args in [vec!["mcp"], vec!["mcp", "--full"]] {
        let mut mcp = start_mcp(root, &args);
        check(&mcp.call_tool("web_documents", req.clone()).unwrap());
    }
    let file = root.join("request.json");
    std::fs::write(&file, &body).unwrap();
    let output = agent_command(root, &["documents", "--request", file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(output.status.success());
    check(std::str::from_utf8(&output.stdout).unwrap());
    let addr = format!("127.0.0.1:{}", free_port());
    let child = agent_command(root, &["serve", "--bind", &addr])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildGuard::new(child);
    for _ in 0..100 {
        if http_request(&addr, "GET", "/health", &[], &[]).ok() == Some(200) {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let (status, response) = http_response(
        &addr,
        "POST",
        "/v1/documents",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .unwrap();
    assert_eq!(status, 200);
    check(&response);
}

#[test]
fn lite_contract_and_argument_errors() {
    let tmp = TempDir::new("contract-lite");
    let root = tmp.path();
    let mut mcp = start_mcp(root, &["mcp"]);
    let tools = mcp.tools_list(TIMEOUT).unwrap();

    let expected: BTreeSet<String> = ["web_search", "web_fetch", "web_documents", "pirgano_config"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(tool_names(&tools), expected);
    // Every connected agent carries this list in its context.
    for name in &expected {
        assert!(tool_schema(&tools, name).get("outputSchema").is_none());
    }
    let size = serde_json::to_string(&tools).unwrap().len();
    assert!(size < 8_000, "lite tool list grew to {size} bytes");

    let search = tool_schema(&tools, "web_search");
    assert_eq!(search["inputSchema"]["required"], json!(["query"]));
    let allow_help = search["inputSchema"]["properties"]["allow_domains"]["description"]
        .as_str()
        .expect("allow_domains description");
    assert!(allow_help.contains("Experimental"), "{allow_help}");
    for field in ["allow_domains", "deny_domains", "exclude_providers"] {
        assert!(
            search["inputSchema"]["properties"].get(field).is_some(),
            "missing web_search field {field}"
        );
    }
    assert_eq!(
        search["inputSchema"]["additionalProperties"].as_bool(),
        Some(false)
    );
    assert_eq!(
        tool_schema(&tools, "web_fetch")["inputSchema"]["required"],
        json!(["url"])
    );

    for args in [
        json!({"query": ""}),
        json!({"queries": ["Roma"]}),
        json!({"query": "Roma", "lat": 41}),
        json!({"query": "Roma", "lang": "italiano"}),
        json!({"query": "Roma", "fetch_top": 5}),
        json!({"query": "Roma", "max_results": 99}),
        json!({"query": "Roma", "categry": "news"}),
    ] {
        let result = mcp.call_tool("web_search", args.clone());
        assert!(result.is_err(), "expected error for {args}");
    }

    let error = mcp
        .call_tool("web_fetch", json!({"url": "http://127.0.0.1/"}))
        .expect_err("loopback fetch must be rejected");
    let message = error.to_string().to_lowercase();
    assert!(message.contains("ssrf"), "unexpected error: {error}");

    let config_text = mcp.call_tool("pirgano_config", json!({})).unwrap();
    let config: Value = serde_json::from_str(&config_text).unwrap();
    assert!(config.is_object());

    assert!(
        mcp.call_tool("web_scrape", json!({})).is_err(),
        "lite server must not expose scrape tools"
    );
}

/// Parsing recurses into the page. Overflowing the stack would end the whole process.
#[test]
fn deeply_nested_pages_do_not_end_the_process() {
    const DEPTH: usize = 1_200;
    let server = TestServer::start(|request| match request.path.as_str() {
        "/robots.txt" => HttpResponse::new(404, Vec::new()),
        _ => HttpResponse::new(
            200,
            format!(
                "<main><p>{}deepest words{}</main>",
                "<b><i>".repeat(DEPTH),
                "</i></b>".repeat(DEPTH)
            ),
        ),
    });
    let tmp = TempDir::new("nested-page");
    let root = tmp.path();
    let config = root.join("nested.toml");
    std::fs::write(&config, "[fetch]\nallow_private_ips=true\n").unwrap();
    let config = config.to_str().unwrap();
    let url = server.url("/nested");

    let output = agent_command(root, &["-c", config, "fetch", &url, "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert!(String::from_utf8_lossy(&output.stdout).contains("deepest words"));

    let mut mcp = start_mcp(root, &["-c", config, "mcp"]);
    let page = mcp
        .call_tool("web_fetch", json!({"url": server.url("/other")}))
        .unwrap();
    assert!(page.contains("deepest words"));
}

#[test]
fn full_contract_and_validation_errors() {
    let tmp = TempDir::new("contract-full");
    let root = tmp.path();
    let mut mcp = start_mcp(root, &["mcp", "--full"]);
    let tools = mcp.tools_list(TIMEOUT).unwrap();

    let mut expected: BTreeSet<String> = [
        "web_search",
        "web_fetch",
        "web_map",
        "web_documents",
        "web_research",
        "web_investigate",
        "web_images",
        "web_capabilities",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if cfg!(feature = "scrape") {
        expected.insert("web_scrape".to_owned());
    }
    assert_eq!(tool_names(&tools), expected);

    let providers_help =
        tool_schema(&tools, "web_search")["inputSchema"]["properties"]["providers"]["description"]
            .as_str()
            .expect("providers description");
    assert!(providers_help.contains("Experimental"), "{providers_help}");

    for (tool, field) in [
        ("web_search", "queries"),
        ("web_research", "queries"),
        ("web_fetch", "urls"),
    ] {
        let required = tool_schema(&tools, tool)["inputSchema"]["required"]
            .as_array()
            .unwrap_or_else(|| panic!("{tool} has no required array"));
        assert!(
            required.iter().any(|value| value.as_str() == Some(field)),
            "{tool} does not require {field}"
        );
        for values in [json!([]), json!([" "])] {
            let args = json!({ field: values });
            assert!(
                mcp.call_tool(tool, args.clone()).is_err(),
                "{tool} accepted {args}"
            );
        }
    }

    let text = mcp
        .call_tool("web_fetch", json!({"urls": ["http://127.0.0.1/"]}))
        .unwrap();
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["pages"][0]["status"], "ssrf_blocked");
}

#[cfg(feature = "scrape")]
#[test]
fn installed_recipe_partial_results_and_watch() {
    let tmp = TempDir::new("contract-recipe");
    let root = tmp.path();
    let root_text = root.to_str().expect("utf-8 temp path");
    let install = agent_command(root, &["install", "skill", "--dir", root_text])
        .output()
        .expect("run install skill");
    assert!(
        install.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&install.stderr)
    );

    let guide = fs::read_to_string(root.join("pirgano/SKILL.md")).unwrap();
    let source_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../integrations/skills/pirgano/SKILL.md");
    let source = fs::read_to_string(source_path).unwrap();
    assert_eq!(guide, source);

    let mut obj: Value = serde_json::from_str(&fence(&guide, "json")).unwrap();
    let recipe = root.join("listing.toml");
    fs::write(&recipe, fence(&guide, "toml")).unwrap();
    let config = root.join("test.toml");
    fs::write(
        &config,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n",
    )
    .unwrap();

    let urls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = urls.clone();
    let server = TestServer::start(move |request| {
        recorded.lock().unwrap().push(request.path.clone());
        match request.path.as_str() {
            "/robots.txt" => HttpResponse::new(200, b"User-agent: *\nDisallow: /hidden".to_vec()),
            "/" => HttpResponse::new(
                200,
                br#"<li><b>A, "B"</b><a href="/file">PDF</a></li><a rel="next" href="/2">2</a>"#
                    .to_vec(),
            ),
            "/2" => HttpResponse::new(
                200,
                br#"<li><b>C</b><a href="/file">PDF</a></li><a rel="next" href="/">1</a>"#.to_vec(),
            ),
            "/bad" => HttpResponse::new(
                200,
                br#"<li><b>C</b><a href="/hidden">PDF</a></li>"#.to_vec(),
            ),
            "/file" => HttpResponse::new(200, sample_pdf("12345")),
            _ => HttpResponse::new(404, Vec::new()),
        }
    });
    let url = server.url("/");
    obj["url"] = Value::String(url.clone());

    let config_text = config.to_str().unwrap();
    let mut mcp = start_mcp(root, &["-c", config_text, "mcp", "--full"]);
    let text = mcp.call_tool("web_scrape", obj.clone()).unwrap();
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["rows"][0]["amount"], "12345");
    assert_eq!(result["warnings"], json!([]));

    let mut partial_args = obj.clone();
    partial_args["url"] = Value::String(server.url("/bad"));
    let text = mcp.call_tool("web_scrape", partial_args).unwrap();
    let partial: Value = serde_json::from_str(&text).unwrap();
    let error = partial["rows"][0]["_error"].as_str().unwrap_or_default();
    assert!(
        error.contains("robots"),
        "unexpected partial row: {partial}"
    );
    assert!(!urls.lock().unwrap().iter().any(|path| path == "/hidden"));

    let recipe_text = recipe.to_str().unwrap();
    for initial in [true, false] {
        let output = agent_command(
            root,
            &[
                "-c",
                config_text,
                "watch",
                &url,
                "--recipe",
                recipe_text,
                "--key",
                "doc",
                "--changes-only",
            ],
        )
        .output()
        .expect("run watch");
        assert!(
            output.status.success(),
            "watch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["initial"].as_bool(), Some(initial));
        assert_eq!(
            data["changes"].as_array().map(Vec::len),
            Some(usize::from(initial))
        );
    }
}

#[test]
fn lite_and_full_tool_sets_do_not_leak() {
    let tmp = TempDir::new("contract-isolation");
    let root = tmp.path();
    let mut lite = start_mcp(root, &["mcp"]);
    let mut full = start_mcp(root, &["mcp", "--full"]);
    let lite_tools = tool_names(&lite.tools_list(TIMEOUT).unwrap());
    let full_tools = tool_names(&full.tools_list(TIMEOUT).unwrap());
    assert_eq!(
        lite_tools,
        ["web_search", "web_fetch", "web_documents", "pirgano_config"]
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    );
    assert!(!lite_tools.contains("web_scrape"));
    assert!(!lite_tools.contains("web_research"));
    assert!(full_tools.contains("web_search"));
    assert!(!full_tools.contains("pirgano_config"));
}
