use crate::util::{Result, clk_tck};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ColdResult {
    pub seconds: f64,
    pub cpu_s: f64,
    pub peak_pss_kib: Option<u64>,
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

fn read_stat(pid: u32) -> Option<(u32, u64)> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let end = text.rfind(')')?;
    let rest = text.get(end + 2..)?;
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() < 15 {
        return None;
    }
    let ppid = parts[1].parse::<u32>().ok()?;
    let mut ticks = 0u64;
    for index in [11usize, 12, 13, 14] {
        ticks = ticks.checked_add(parts[index].parse::<u64>().ok()?)?;
    }
    Some((ppid, ticks))
}

pub fn process_tree(pid: u32) -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut found = false;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(candidate) = name.parse::<u32>() else {
            continue;
        };
        let Some((ppid, _)) = read_stat(candidate) else {
            continue;
        };
        children.entry(ppid).or_default().push(candidate);
        if candidate == pid {
            found = true;
        }
    }
    if !found {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut todo = vec![pid];
    while let Some(current) = todo.pop() {
        out.push(current);
        if let Some(kids) = children.get(&current) {
            todo.extend(kids.iter().copied());
        }
    }
    out
}

fn find_kib(text: &str, key: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let value = rest.split_whitespace().next()?;
            if let Ok(parsed) = value.parse::<u64>() {
                return Some(parsed);
            }
        }
    }
    None
}

pub fn tree_pss_kib(pid: u32, tree: Option<&[u32]>) -> Option<u64> {
    let owned;
    let pids: &[u32] = match tree {
        Some(tree) => tree,
        None => {
            owned = process_tree(pid);
            &owned
        }
    };
    let mut total = 0u64;
    let mut seen = false;
    for child in pids {
        if let Ok(text) = fs::read_to_string(format!("/proc/{child}/smaps_rollup"))
            && let Some(value) = find_kib(&text, "Pss:")
        {
            total = total.saturating_add(value);
            seen = true;
            continue;
        }
        if let Ok(text) = fs::read_to_string(format!("/proc/{child}/status"))
            && let Some(value) = find_kib(&text, "VmRSS:")
        {
            total = total.saturating_add(value);
            seen = true;
        }
    }
    if seen { Some(total) } else { None }
}

pub fn tree_cpu_s(pid: u32, tree: Option<&[u32]>) -> Option<f64> {
    let owned;
    let pids: &[u32] = match tree {
        Some(tree) => tree,
        None => {
            owned = process_tree(pid);
            &owned
        }
    };
    let mut ticks = 0u64;
    let mut seen = false;
    for child in pids {
        if let Some((_, value)) = read_stat(*child) {
            ticks = ticks.saturating_add(value);
            seen = true;
        }
    }
    if seen {
        Some(ticks as f64 / clk_tck())
    } else {
        None
    }
}

pub struct Sampler {
    pid: u32,
    interval: Duration,
    data: Arc<Mutex<SamplerData>>,
    control: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

#[derive(Default)]
struct SamplerData {
    samples: Vec<u64>,
    cpu_samples: Vec<f64>,
}

impl Sampler {
    pub fn new(pid: u32, interval: Duration) -> Self {
        Self {
            pid,
            interval,
            data: Arc::new(Mutex::new(SamplerData::default())),
            control: Arc::new((Mutex::new(false), Condvar::new())),
            handle: None,
        }
    }

    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let pid = self.pid;
        let interval = self.interval;
        let data = self.data.clone();
        let control = self.control.clone();
        let handle = thread::spawn(move || {
            let sample = || {
                let tree = process_tree(pid);
                let pss = tree_pss_kib(pid, Some(&tree));
                let cpu = tree_cpu_s(pid, Some(&tree));
                let mut guard = data.lock().unwrap();
                if let Some(value) = pss {
                    guard.samples.push(value);
                }
                if let Some(value) = cpu {
                    guard.cpu_samples.push(value);
                }
            };
            sample();
            loop {
                let (lock, condvar) = &*control;
                let guard = lock.lock().unwrap();
                let (guard, _) = condvar.wait_timeout(guard, interval).unwrap();
                if *guard {
                    break;
                }
                drop(guard);
                sample();
            }
        });
        self.handle = Some(handle);
    }

    pub fn stop(&mut self) {
        let (lock, condvar) = &*self.control;
        {
            let mut stopped = lock.lock().unwrap();
            *stopped = true;
            condvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn reset(&self) {
        let mut guard = self.data.lock().unwrap();
        guard.samples.clear();
        guard.cpu_samples.clear();
    }

    pub fn peak(&self) -> Option<u64> {
        self.data.lock().unwrap().samples.iter().copied().max()
    }

    pub fn median(&self) -> Option<f64> {
        let guard = self.data.lock().unwrap();
        if guard.samples.is_empty() {
            return None;
        }
        let mut values = guard.samples.clone();
        values.sort_unstable();
        let n = values.len();
        if n % 2 == 1 {
            Some(values[n / 2] as f64)
        } else {
            Some((values[n / 2 - 1] as f64 + values[n / 2] as f64) / 2.0)
        }
    }

    pub fn cpu_samples(&self) -> Vec<f64> {
        self.data.lock().unwrap().cpu_samples.clone()
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop();
    }
}

fn children_cpu_s() -> f64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) != 0 {
            return 0.0;
        }
        usage.ru_utime.tv_sec as f64
            + usage.ru_utime.tv_usec as f64 / 1_000_000.0
            + usage.ru_stime.tv_sec as f64
            + usage.ru_stime.tv_usec as f64 / 1_000_000.0
    }
}

pub fn run_cold(
    cmd: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    timeout: Duration,
) -> Result<ColdResult> {
    if cmd.is_empty() {
        return Err("empty command".into());
    }
    use std::os::unix::process::CommandExt;
    let before = children_cpu_s();
    let started = Instant::now();
    let mut command = Command::new(&cmd[0]);
    command
        .args(&cmd[1..])
        .stdin(Stdio::null())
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
    let mut sampler = Sampler::new(pid, Duration::from_millis(5));
    sampler.start();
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
    let mut timed_out = false;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let target = -(pid as i32);
                    unsafe {
                        libc::kill(target, libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let status = child.wait().ok();
                    break status;
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => break None,
        }
    };
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let seconds = started.elapsed().as_secs_f64();
    sampler.stop();
    let peak_pss_kib = sampler.peak();
    let after = children_cpu_s();
    let cpu_s = (after - before).max(0.0);
    let returncode = status.and_then(|status| status.code()).unwrap_or(-1);
    Ok(ColdResult {
        seconds,
        cpu_s,
        peak_pss_kib,
        returncode,
        stdout: String::from_utf8_lossy(&stdout_bytes).to_string(),
        stderr: String::from_utf8_lossy(&stderr_bytes).to_string(),
        timed_out,
    })
}

pub fn wait_timeout_flag(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn env_map() -> HashMap<String, String> {
        let mut env = HashMap::new();
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        env
    }

    #[test]
    fn cold_runner_captures_output_and_metrics() {
        let cmd = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "printf ok".to_string(),
        ];
        let result = run_cold(&cmd, &env_map(), Path::new("."), Duration::from_secs(10)).unwrap();
        assert_eq!(result.returncode, 0);
        assert_eq!(result.stdout.trim(), "ok");
        assert!(!result.timed_out);
        assert!(result.cpu_s >= 0.0);
        assert!(result.seconds > 0.0);
        assert!(result.peak_pss_kib.is_none_or(|pss| pss > 0));
    }

    #[test]
    fn cold_runner_times_out_and_kills_group() {
        let cmd = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "sleep 2".to_string(),
        ];
        let started = Instant::now();
        let result =
            run_cold(&cmd, &env_map(), Path::new("."), Duration::from_millis(100)).unwrap();
        assert!(result.timed_out);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(result.seconds < 1.5);
    }

    #[test]
    fn sampler_reads_process_tree() {
        let mut process = Command::new("/bin/sh")
            .args(["-c", "sleep 0.3"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = process.id();
        let mut sampler = Sampler::new(pid, Duration::from_millis(10));
        sampler.start();
        thread::sleep(Duration::from_millis(100));
        let pss = tree_pss_kib(pid, None);
        let cpu = tree_cpu_s(pid, None);
        sampler.stop();
        let _ = process.wait();
        assert!(pss.is_some_and(|value| value > 0));
        assert!(cpu.is_some_and(|value| value >= 0.0));
        assert!(sampler.peak().is_some_and(|value| value > 0));
    }
}
