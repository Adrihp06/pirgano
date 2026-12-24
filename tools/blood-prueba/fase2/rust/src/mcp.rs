//! MCP over standard input and output: one JSON-RPC message per line.
use crate::{Net, Options, page_json, read_source};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub fn serve(o: &Options) -> Result<(), String> {
    let mut net = Net::default();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(v) = answer(&line, o, &mut net) {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{v}").and_then(|_| out.flush()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn answer(line: &str, o: &Options, net: &mut Net) -> Option<Value> {
    let failed = |id: Value, code: i64, message: &str| Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    let Ok(m) = serde_json::from_str::<Value>(line) else {
        return failed(Value::Null, -32700, "parse error");
    };
    let Some(method) = m["method"].as_str() else {
        return failed(Value::Null, -32700, "parse error");
    };
    // A message without id is a notification: no answer.
    let id = m.get("id")?.clone();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": m["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "lector", "version": "0.1.0"},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [{
            "name": "web_fetch",
            "description": "Read a page and return its main content as clean Markdown.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "Page to read."},
                    "selector": {"type": "string", "description": "CSS selector of the part to read (default main)."},
                },
                "required": ["url"],
                "additionalProperties": false,
            },
        }]}),
        "tools/call" => {
            if m["params"]["name"] != "web_fetch" {
                return failed(id, -32602, "unknown tool");
            }
            let a = &m["params"]["arguments"];
            let Some(url) = a["url"].as_str() else {
                return failed(id, -32602, "invalid arguments");
            };
            let selector = a["selector"].as_str().unwrap_or(&o.selector);
            let (text, bad) = match read_source(url, selector, o, net) {
                Ok(p) => (page_json(url, &p), false),
                Err(e) => (e, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": bad})
        }
        _ => return failed(id, -32601, "method not found"),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}
