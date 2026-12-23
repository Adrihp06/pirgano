#![allow(dead_code)]

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct TempDir(tempfile::TempDir);

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        Self(
            tempfile::Builder::new()
                .prefix(prefix)
                .tempdir()
                .expect("create isolated test directory"),
        )
    }
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}
/// Clear inherited variables so tests cannot read real credentials or user config.
pub fn isolated_env(cmd: &mut Command, root: &Path) {
    cmd.env_clear();
    // Windows networking does not work without SystemRoot.
    for name in ["PATH", "SystemRoot"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_CACHE_HOME", root);
}

pub struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    pub fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    pub fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("child still alive")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub enum ToolCallError {
    Rpc(String),
    Tool(String),
}

impl std::fmt::Debug for ToolCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(message) => write!(f, "rpc error: {message}"),
            Self::Tool(message) => write!(f, "tool error: {message}"),
        }
    }
}

impl std::fmt::Display for ToolCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(message) => write!(f, "rpc error: {message}"),
            Self::Tool(message) => write!(f, "tool error: {message}"),
        }
    }
}

pub struct McpClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<Option<String>>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    timeout: Duration,
}

impl McpClient {
    pub fn start(cmd: &mut Command, timeout: Duration) -> Result<Self, String> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawning MCP server: {e}"))?;
        let stdin = child.stdin.take().ok_or("missing MCP stdin")?;
        let stdout = child.stdout.take().ok_or("missing MCP stdout")?;
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(Some(line)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(None);
        });
        let mut client = Self {
            child: Some(child),
            stdin: Some(stdin),
            lines: rx,
            reader: Some(reader),
            next_id: 0,
            timeout,
        };
        client
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "rust-tests", "version": "1"}
                }),
                timeout,
            )
            .map_err(|e| format!("MCP initialize failed: {e:?}"))?;
        client
            .notify("notifications/initialized")
            .map_err(|e| format!("MCP initialized notification failed: {e}"))?;
        Ok(client)
    }

    pub fn send(&mut self, value: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("MCP stdin closed")?;
        let line = serde_json::to_string(value).map_err(|e| e.to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("writing MCP request: {e}"))
    }

    /// Close the input, as a client that leaves, and return how long the server takes to end.
    pub fn close(mut self, limit: Duration) -> Option<Duration> {
        let start = Instant::now();
        drop(self.stdin.take());
        while start.elapsed() < limit {
            if self.child.as_mut()?.try_wait().ok()?.is_some() {
                return Some(start.elapsed());
            }
            thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        self.send(&json!({"jsonrpc": "2.0", "method": method}))
    }

    fn rpc_value(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ToolCallError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(&request).map_err(ToolCallError::Rpc)?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ToolCallError::Rpc(format!(
                    "timeout after {:.1}s",
                    timeout.as_secs_f64()
                )));
            }
            match self.lines.recv_timeout(remaining) {
                Ok(Some(line)) => {
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        return Err(ToolCallError::Rpc(error.to_string()));
                    }
                    return value
                        .get("result")
                        .cloned()
                        .ok_or_else(|| ToolCallError::Rpc("response without result".into()));
                }
                Ok(None) => return Err(ToolCallError::Rpc("server exited".into())),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(ToolCallError::Rpc(format!(
                        "timeout after {:.1}s",
                        timeout.as_secs_f64()
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ToolCallError::Rpc("server exited".into()));
                }
            }
        }
    }

    fn rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ToolCallError> {
        self.rpc_value(method, params, timeout)
    }

    pub fn tools_list(&mut self, timeout: Duration) -> Result<Vec<Value>, ToolCallError> {
        let result = self.rpc("tools/list", json!({}), timeout)?;
        result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| ToolCallError::Rpc("tools/list response without tools".into()))
    }

    pub fn call_tool(&mut self, name: &str, args: Value) -> Result<String, ToolCallError> {
        let result = self.rpc(
            "tools/call",
            json!({"name": name, "arguments": args}),
            self.timeout,
        )?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|content| {
                content
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(ToolCallError::Tool(text));
        }
        Ok(text)
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(self.stdin.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub fn tool_names(tools: &[Value]) -> BTreeSet<String> {
    tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

pub fn tool_schema<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools
        .iter()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
        .unwrap_or_else(|| panic!("missing tool {name}"))
}
