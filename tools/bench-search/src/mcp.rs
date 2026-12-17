//! Minimal MCP stdio client with a per-call timeout and restart on failure.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::pyjson::{dumps, py_str};

/// Validate timing options without floating point conversions that can panic.
pub(crate) fn interval(seconds: f64) -> Result<Duration, String> {
    let duration = Duration::try_from_secs_f64(seconds)
        .map_err(|_| "expected a finite nonnegative duration".to_string())?;
    Instant::now()
        .checked_add(duration)
        .ok_or("timing budget too large")?;
    Ok(duration)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    Message(String),
    Rpc(String),
}

impl ToolError {
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message) | Self::Rpc(message) => message,
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ToolError {}

pub struct Mcp {
    pub cmd: Vec<String>,
    pub env: BTreeMap<OsString, OsString>,
    pub timeout: f64,
    pub context_tokens: usize,
    process: Option<Child>,
    lines: Option<Receiver<Option<String>>>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
}

impl Mcp {
    pub fn new(cmd: Vec<String>, env: BTreeMap<OsString, OsString>, timeout: f64) -> Self {
        Self {
            cmd,
            env,
            timeout,
            context_tokens: 0,
            process: None,
            lines: None,
            reader: None,
            next_id: 0,
        }
    }

    pub fn start(&mut self) -> Result<(), ToolError> {
        self.close();
        if interval(self.timeout)
            .map_err(ToolError::Message)?
            .is_zero()
        {
            return Err(ToolError::Message("expected a positive timeout".into()));
        }
        if self.cmd.is_empty() {
            return Err(ToolError::Message("empty command".into()));
        }
        let mut command = Command::new(&self.cmd[0]);
        command.args(&self.cmd[1..]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command.env_clear();
        command.envs(&self.env);
        let mut child = command
            .spawn()
            .map_err(|error| ToolError::Message(error.to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ToolError::Message("server stdout unavailable".into()))?;
        let (sender, receiver) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if sender.send(Some(line)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = sender.send(None);
        });
        self.process = Some(child);
        self.lines = Some(receiver);
        self.reader = Some(reader);
        self.next_id = 0;

        let init = self.rpc(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "bench", "version": "1"}
            }),
        )?;
        let mut notification = Map::new();
        notification.insert("jsonrpc".into(), json!("2.0"));
        notification.insert("method".into(), json!("notifications/initialized"));
        self.send(&Value::Object(notification))?;
        let tools_reply = self.rpc("tools/list", json!({}))?;
        let tools = tools_reply
            .get("tools")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let instructions = init
            .get("instructions")
            .and_then(Value::as_str)
            .unwrap_or("");
        let dumped = dumps(&tools, true, None);
        self.context_tokens = (dumped.chars().count() + instructions.chars().count()) / 4;
        Ok(())
    }

    fn send(&mut self, message: &Value) -> Result<(), ToolError> {
        let line = dumps(message, true, None);
        let process = self
            .process
            .as_mut()
            .ok_or_else(|| ToolError::Message("server not started".into()))?;
        let stdin = process
            .stdin
            .as_mut()
            .ok_or_else(|| ToolError::Message("server stdin unavailable".into()))?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|error| ToolError::Message(error.to_string()))
    }

    fn timeout_text(&self) -> String {
        if self.timeout.fract() == 0.0 {
            format!("{}", self.timeout as i64)
        } else {
            format!("{}", self.timeout)
        }
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, ToolError> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = Map::new();
        message.insert("jsonrpc".into(), json!("2.0"));
        message.insert("id".into(), json!(id));
        message.insert("method".into(), json!(method));
        message.insert("params".into(), params);
        self.send(&Value::Object(message))?;
        let duration = interval(self.timeout).map_err(ToolError::Message)?;
        let start = Instant::now();
        loop {
            let wait = duration.checked_sub(start.elapsed()).ok_or_else(|| {
                ToolError::Message(format!("timeout after {}s", self.timeout_text()))
            })?;
            let received = {
                let lines = self
                    .lines
                    .as_ref()
                    .ok_or_else(|| ToolError::Message("server not started".into()))?;
                lines.recv_timeout(wait)
            };
            let line = match received {
                Ok(Some(line)) => line,
                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ToolError::Message("server exited".into()));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(ToolError::Message(format!(
                        "timeout after {}s",
                        self.timeout_text()
                    )));
                }
            };
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let same_id = data
                .get("id")
                .and_then(Value::as_u64)
                .map(|value| value == id)
                .unwrap_or(false);
            if same_id {
                if let Some(error) = data.get("error") {
                    let message: String = py_str(error).chars().take(300).collect();
                    return Err(ToolError::Rpc(message));
                }
                return data
                    .get("result")
                    .cloned()
                    .ok_or_else(|| ToolError::Message("missing result".into()));
            }
        }
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> Result<String, ToolError> {
        let attempted = (|| -> Result<Value, ToolError> {
            let dead = match self.process.as_mut() {
                None => true,
                Some(process) => match process.try_wait() {
                    Ok(Some(_)) => true,
                    Ok(None) => false,
                    Err(_) => true,
                },
            };
            if dead {
                self.close();
                self.start()?;
            }
            self.rpc("tools/call", json!({"name": tool, "arguments": arguments}))
        })();
        let result = match attempted {
            Ok(result) => result,
            Err(ToolError::Rpc(message)) => return Err(ToolError::Rpc(message)),
            Err(error) => {
                self.close();
                return Err(ToolError::Message(error.to_string()));
            }
        };
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        item.get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if result.get("isError").map(py_truthy).unwrap_or(false) {
            return Err(ToolError::Message(text.chars().take(300).collect()));
        }
        Ok(text)
    }

    pub fn close(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
        self.lines = None;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        self.close();
    }
}

fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}
