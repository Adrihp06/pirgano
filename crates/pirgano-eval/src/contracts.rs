//! Exercise the release over actual stdio, without contacting providers.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub(super) struct Mcp {
    child: Child,
    rx: Receiver<V>,
    id: u32,
    instructions: String,
}
impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Mcp {
    pub(super) fn start(runner: &Runner, args: &[&str]) -> Result<Self> {
        let mut cmd = runner.command();
        if args.first() == Some(&"--profile") {
            fs::write(runner.home.path().join("broken.toml"), "[invalid")?;
            cmd.env("PIRGANO_CONFIG", runner.home.path().join("broken.toml"))
                .env("PIRGANO_CACHE_DIR", runner.home.path().join("global"));
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().context("missing stdout")?;
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(msg) = serde_json::from_str::<V>(&line) else {
                    break;
                };
                if msg.get("id").is_some() && tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut m = Self {
            child,
            rx,
            id: 0,
            instructions: String::new(),
        };
        let hello=m.rpc("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"pirgano-eval","version":"1"}}))?;
        ensure!(
            hello["result"]["capabilities"]["tools"].is_object(),
            "missing MCP capabilities"
        );
        m.instructions = hello["result"]["instructions"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        m.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(m)
    }
    fn send(&mut self, v: V) -> Result<()> {
        let input = self.child.stdin.as_mut().context("missing stdin")?;
        writeln!(input, "{v}")?;
        input.flush()?;
        Ok(())
    }
    fn rpc(&mut self, method: &str, params: V) -> Result<V> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","method":method,"id":self.id,"params":params}))?;
        let msg = self
            .rx
            .recv_timeout(Duration::from_secs(15))
            .context("MCP timeout or invalid reply")?;
        ensure!(
            msg["id"] == self.id && msg["jsonrpc"] == "2.0",
            "invalid envelope"
        );
        Ok(msg)
    }
    pub(super) fn call(&mut self, name: &str, args: V, fail: bool) -> Result<V> {
        let msg = self.rpc("tools/call", json!({"name":name,"arguments":args}))?;
        ensure!(
            (msg.get("error").is_some() || msg["result"]["isError"] == true) == fail,
            "unexpected tool status for {name}"
        );
        if fail {
            return Ok(msg);
        }
        if let Some(content) = msg["result"].get("structuredContent") {
            return Ok(content.clone());
        }
        Ok(serde_json::from_str(
            msg["result"]["content"][0]["text"]
                .as_str()
                .context("no tool text")?,
        )?)
    }
    fn reject(&mut self, name: &str, args: V, expected: &str) -> Result<()> {
        let reply = self.call(name, args, true)?;
        let message = if reply.get("error").is_some() {
            ensure!(
                reply["error"]["code"] == -32602,
                "wrong error code for {name}"
            );
            reply["error"]["message"].as_str()
        } else {
            reply["result"]["content"][0]["text"].as_str()
        };
        ensure!(
            message.is_some_and(|s| s.contains(expected)),
            "wrong rejection reason for {name}"
        );
        Ok(())
    }
    fn schema(&mut self, expected: &[&str]) -> Result<V> {
        self.schema_accepting_documents(expected, false, false)
    }

    // Keep the 0.2.3 snapshot comparable: validate additive tools separately and
    // digest the unchanged legacy surface. Profiles must still reject any new tools.
    fn schema_accepting_documents(
        &mut self,
        expected: &[&str],
        documents_allowed: bool,
        research_allowed: bool,
    ) -> Result<V> {
        let msg = self.rpc("tools/list", json!({}))?;
        let mut schemas = json!({});
        let mut documents = false;
        let mut research = false;
        for tool in msg["result"]["tools"].as_array().context("missing tools")? {
            let name = tool["name"].as_str().context("bad name")?;
            if documents_allowed && name == "web_documents" {
                ensure!(
                    !documents && tool["inputSchema"]["properties"]["urls"].is_object(),
                    "invalid public document schema"
                );
                documents = true;
                continue;
            }
            if research_allowed && name == "web_investigate" {
                ensure!(
                    !research
                        && tool["inputSchema"]["properties"]["query"].is_object()
                        && tool["inputSchema"]["required"] == json!(["query"]),
                    "invalid guided research schema"
                );
                research = true;
                continue;
            }
            ensure!(
                expected.contains(&name)
                    && schemas.get(name).is_none()
                    && tool["inputSchema"].is_object(),
                "unexpected tool {name}"
            );
            schemas[name] = tool.clone();
        }
        ensure!(
            schemas.as_object().unwrap().len() == expected.len(),
            "missing tools"
        );
        ensure!(
            research_allowed == research,
            "guided research tool presence changed"
        );
        schemas.sort_all_objects();
        if documents {
            let reply = self.call(
                "web_documents",
                json!({"urls":["http://127.0.0.1/"],"max_documents":1}),
                false,
            )?;
            ensure!(
                reply["schema"] == "pirgano.documents/v1"
                    && reply["documents"][0]["page"]["reason"] == "ssrf_blocked",
                "public document contract drift"
            );
        }
        Ok(schemas)
    }
}
pub fn run(runner: &Runner, report: &mut V) -> Result<()> {
    report["inputs"]["contracts"] = json!(1);
    let mut lite = Mcp::start(runner, &["mcp"])?;
    let schema = lite.schema_accepting_documents(
        &["web_search", "web_fetch", "pirgano_config"],
        true,
        false,
    )?;
    ensure!(
        schema["web_search"]["inputSchema"]["required"] == json!(["query"])
            && schema["web_fetch"]["inputSchema"]["required"] == json!(["url"])
            && schema["web_search"]["inputSchema"]["additionalProperties"] == false,
        "lite schema drift"
    );
    for (args, reason) in [
        (json!({"query":""}), "query must not be empty"),
        (json!({"queries":["Roma"]}), "unknown field `queries`"),
        (json!({"query":"Roma","lat":41}), "both lat"),
        (
            json!({"query":"Roma","lang":"italiano"}),
            "two-letter language code",
        ),
        (json!({"query":"Roma","fetch_top":5}), "fetch_top must"),
        (json!({"query":"Roma","max_results":99}), "max_results must"),
        (
            json!({"query":"Roma","categry":"news"}),
            "unknown field `categry`",
        ),
    ] {
        lite.reject("web_search", args, reason)?;
    }
    let failure = lite.call("web_fetch", json!({"url":"http://127.0.0.1/"}), true)?;
    ensure!(
        failure.to_string().to_lowercase().contains("ssrf"),
        "wrong fetch rejection"
    );
    ensure!(
        lite.call("pirgano_config", json!({}), false)?.is_object(),
        "invalid configuration"
    );
    report["cases"]["mcp/lite"] = schema_digest(&schema, &lite.instructions)?;
    drop(lite);
    let mut full = Mcp::start(runner, &["mcp", "--full"])?;
    let schema = full.schema_accepting_documents(
        &[
            "web_search",
            "web_fetch",
            "web_scrape",
            "web_map",
            "web_research",
            "web_images",
            "web_capabilities",
        ],
        true,
        true,
    )?;
    for (name, field) in [
        ("web_search", "queries"),
        ("web_research", "queries"),
        ("web_fetch", "urls"),
    ] {
        for v in [json!([]), json!([" "])] {
            full.reject(name, json!({(field):v}), &format!("{field} must contain"))?;
        }
    }
    let reply = full.call("web_fetch", json!({"urls":["http://127.0.0.1/"]}), false)?;
    ensure!(
        reply["pages"][0]["status"] == "ssrf_blocked",
        "private address not blocked"
    );
    report["cases"]["mcp/full"] = schema_digest(&schema, &full.instructions)?;
    drop(full);
    let mut web = Mcp::start(runner, &["--profile", "web", "mcp"])?;
    let mut pdf = Mcp::start(runner, &["--profile", "pdf", "mcp"])?;
    report["cases"]["profiles/web"] =
        schema_digest(&web.schema(&["web_search"])?, &web.instructions)?;
    report["cases"]["profiles/pdf"] = schema_digest(
        &pdf.schema(&["web_scrape", "web_fetch"])?,
        &pdf.instructions,
    )?;
    pdf.reject("web_search", json!({"query":"test"}), "tool not found")?;
    web.reject(
        "web_fetch",
        json!({"url":"https://example.org"}),
        "tool not found",
    )?;
    web.reject(
        "web_search",
        json!({"query":"test","fetch_top":2}),
        "unknown field `fetch_top`",
    )?;
    ensure!(
        !runner.home.path().join("global").exists(),
        "global cache leak"
    );
    for (mode, domains) in [
        ("people", json!([])),
        ("discussions", json!([])),
        ("pages", json!(["a.example", "b.example"])),
        ("people", json!(["example.org OR site:elsewhere.example"])),
    ] {
        let v = web.call(
            "web_search",
            json!({"query":"gardening","providers":[mode],"allow_domains":domains}),
            false,
        )?;
        ensure!(
            v["results"] == json!([]) && v["warnings"].to_string().contains("allow_domains"),
            "invalid domain accepted"
        );
    }
    for (key, value, msg) in [
        ("deny_domains", "example.org", "allow_domains"),
        ("exclude_providers", "web_engines", "excluded providers"),
    ] {
        let v=web.call("web_search",json!({"query":"gardening","providers":["people"],"allow_domains":["blog.example.org"],(key):[value]}),false)?;
        ensure!(
            v["results"] == json!([]) && v["warnings"].to_string().contains(msg),
            "exclusion not enforced"
        );
    }
    for profile in ["auto", "watch", "fetch", "scrape"] {
        let mut client = Mcp::start(runner, &["--profile", profile, "mcp"])?;
        report["cases"][format!("profiles/{profile}")] = schema_digest(
            &client.schema(&[&format!("web_{profile}")])?,
            &client.instructions,
        )?;
    }
    Ok(())
}
fn schema_digest(schema: &V, instructions: &str) -> Result<V> {
    ensure!(
        !instructions.trim().is_empty(),
        "missing server instructions"
    );
    let mut result = json!({"$instructions":hash(instructions)});
    for (name, item) in schema.as_object().context("invalid tools")? {
        let mut metadata = item.clone();
        let input = metadata
            .as_object_mut()
            .context("invalid tool")?
            .remove("inputSchema")
            .context("missing input schema")?;
        // Keep the original input digest comparable and pinpoint textual or output changes.
        result[name] = json!(hash(serde_json::to_vec(&input)?));
        result[format!("{name}.metadata")] = json!(hash(serde_json::to_vec(&metadata)?));
    }
    Ok(result)
}

#[test]
fn metadata_drift_is_separate_from_request_shape() {
    let mut tools = json!({"web_search":{"inputSchema":{},"description":"old"}});
    let a = schema_digest(&tools, "cite sources").unwrap();
    tools["web_search"]["description"] = json!("new");
    let b = schema_digest(&tools, "cite sources").unwrap();
    assert_eq!(a["web_search"], b["web_search"]);
    assert_ne!(a["web_search.metadata"], b["web_search.metadata"]);
    assert_ne!(
        b["$instructions"],
        schema_digest(&tools, "new instructions").unwrap()["$instructions"]
    );
}

pub fn smoke(bin: PathBuf, full: bool, calls: Vec<String>) -> Result<()> {
    ensure!(
        calls.len().is_multiple_of(2),
        "expected tool name and JSON arguments in pairs"
    );
    let runner = Runner {
        bin: bin.canonicalize()?,
        home: tempfile::tempdir()?,
    };
    let mut mcp = Mcp::start(&runner, if full { &["mcp", "--full"] } else { &["mcp"] })?;
    let msg = mcp.rpc("tools/list", json!({}))?;
    let tools = msg["result"]["tools"]
        .as_array()
        .context("missing tool list")?;
    let bytes = serde_json::to_vec(tools)?.len() + mcp.instructions.len();
    println!(
        "{} tools, {bytes} UTF-8 bytes including instructions (~{} tokens)",
        tools.len(),
        bytes / 4
    );
    for tool in tools {
        println!(
            "{}  {} bytes",
            tool["name"],
            serde_json::to_vec(tool)?.len()
        );
    }
    for pair in calls.as_chunks::<2>().0 {
        let args: V = serde_json::from_str(&pair[1])?;
        ensure!(args.is_object(), "tool arguments must be a JSON object");
        let body = mcp.call(&pair[0], args, false)?.to_string();
        println!(
            "{}  {} bytes\n{}",
            pair[0],
            body.len(),
            body.chars().take(900).collect::<String>()
        );
    }
    Ok(())
}
