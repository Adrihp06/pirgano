use crate::util::{Result, python_json_dumps_len};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub struct McpClient {
    child: Option<Child>,
    pid: u32,
    stdin: Option<ChildStdin>,
    lines: Receiver<Option<String>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    timeout: Duration,
    next_id: u64,
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

impl McpClient {
    pub fn open(
        cmd: &[String],
        env: &HashMap<String, String>,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<Self> {
        if cmd.is_empty() {
            return Err("empty MCP command".into());
        }
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(&cmd[0]);
        command
            .args(&cmd[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot spawn {}: {error}", cmd[0]))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "missing MCP stdout".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "missing MCP stderr".to_string())?;
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) => {
                        let _ = sender.send(None);
                        break;
                    }
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&raw).trim_end().to_string();
                        if sender.send(Some(text)).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = sender.send(None);
                        break;
                    }
                }
            }
        });
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_clone = stderr_tail.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            for line in reader.by_ref().lines() {
                match line {
                    Ok(text) => {
                        let mut tail = stderr_clone.lock().unwrap();
                        if tail.len() == 40 {
                            tail.pop_front();
                        }
                        tail.push_back(text);
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            child: Some(child),
            pid,
            stdin,
            lines: receiver,
            stderr: stderr_tail,
            timeout,
            next_id: 0,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn send(&mut self, message: &Value) -> Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("server not running".into());
        };
        let text = serde_json::to_string(message)
            .map_err(|error| format!("cannot serialize MCP message: {error}"))?;
        stdin
            .write_all(text.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("cannot write MCP request: {error}"))
    }

    fn rpc(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        self.send(&message)?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("timeout after {}s", timeout.as_secs_f64()));
            }
            let line = match self.lines.recv_timeout(remaining) {
                Ok(Some(line)) => line,
                Ok(None) => return Err("server exited".into()),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("timeout after {}s", timeout.as_secs_f64()));
                }
                Err(RecvTimeoutError::Disconnected) => return Err("server exited".into()),
            };
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if data.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = data.get("error") {
                return Err(truncate_chars(&error.to_string(), 500));
            }
            return data
                .get("result")
                .cloned()
                .ok_or_else(|| "missing MCP result".into());
        }
    }

    pub fn initialize(&mut self) -> Result<(Value, Value, usize)> {
        let init = self.rpc(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "bench-documents", "version": "1"}
            }),
            self.timeout,
        )?;
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))?;
        let tools_result = self.rpc("tools/list", json!({}), self.timeout)?;
        let tools = tools_result.get("tools").cloned().unwrap_or(Value::Null);
        let instructions = init
            .get("instructions")
            .and_then(Value::as_str)
            .map(|text| text.chars().count())
            .unwrap_or(0);
        let context_chars = python_json_dumps_len(&tools) + instructions;
        Ok((init, tools, context_chars))
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> Result<String> {
        let result = self.rpc(
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
            self.timeout,
        )?;
        tool_result_text(&result)
    }

    pub fn dead(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => child
                .try_wait()
                .map(|status| status.is_some())
                .unwrap_or(true),
            None => true,
        }
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr.lock().unwrap().iter().cloned().collect()
    }

    pub fn close(&mut self) {
        self.stdin.take();
        let Some(mut child) = self.child.take() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    unsafe {
                        libc::kill(-(self.pid as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.close();
        }
    }
}

pub fn tool_result_text(result: &Value) -> Result<String> {
    let mut parts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for item in content {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_string());
            }
        }
    }
    let text = parts.join("\n");
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(truncate_chars(&text, 500));
    }
    Ok(text)
}

pub fn read_exact_available(mut reader: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    let _ = reader.read_to_end(&mut data);
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn joins_tool_content_and_reports_errors() {
        let ok = json!({"content": [{"type": "text", "text": "{\"rows\":[]}"}]});
        assert_eq!(tool_result_text(&ok).unwrap(), "{\"rows\":[]}");
        let error = json!({"isError": true, "content": [{"text": "bad"}]});
        assert_eq!(tool_result_text(&error).unwrap_err(), "bad");
    }

    #[test]
    fn python_json_length_shape() {
        let tools = json!([{"name": "web_scrape", "inputSchema": {"type": "object"}}]);
        let len = python_json_dumps_len(&tools);
        assert!(len > 40);
    }
}
