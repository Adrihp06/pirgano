"""Offline, reproducible document benchmark: Pirgano vs Python, LangChain and Playwright.

The workload is the historical Canary Islands BOE tender example. A local HTTP
server serves frozen public listing pages and PDFs; no external network or
credentials are used. See docs/BENCH_DOCUMENTS.md for method and limits.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import platform
import queue
import random
import re
import resource
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import unicodedata
from collections import Counter, defaultdict, deque
from dataclasses import dataclass, field
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

import bench_documents_fixtures as fixtures_mod

HERE = Path(__file__).resolve().parent
PROJECT_ROOT = HERE.parent
DEFAULT_FIXTURES = fixtures_mod.DEFAULT_FIXTURES
DEFAULT_BIN = PROJECT_ROOT / "target" / "release" / "pirgano"
DEFAULT_WORKER = HERE / "bench_documents_worker.py"
BENCH_VERSION = 1
SCHEMA = 1
FIELDS = fixtures_mod.FIELDS
TEXT_LIMIT = 20000
CLK_TCK = os.sysconf("SC_CLK_TCK") if hasattr(os, "sysconf") else 100


class BenchError(RuntimeError):
    pass


class ToolError(RuntimeError):
    pass


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def collapse(text: str) -> str:
    return " ".join(text.split())


def sha256(path: Path) -> str:
    import hashlib

    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


class FixtureServer:
    def __init__(self, fixtures: fixtures_mod.Fixtures):
        self.fixtures = fixtures
        self.files = {"/robots.txt": b"User-agent: *\nAllow: /\n"}
        for listing in fixtures.listings:
            data = (fixtures.root / listing.file).read_bytes()
            self.files[listing.url] = data
        for doc in fixtures.docs.values():
            path = f"/boe/dias/{doc.date.replace('-', '/')}/pdfs/{doc.pdf}"
            self.files[path] = (fixtures.root / doc.pdf).read_bytes()
        self.requests = Counter()
        self.lock = threading.Lock()
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                path = urlsplit(self.path).path
                data = server.files.get(path)
                with server.lock:
                    server.requests[path] += 1
                if data is None:
                    body = b"not found\n"
                    self.send_response(404)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if path.endswith(".pdf"):
                    content_type = "application/pdf"
                elif path.endswith(".html") or path.startswith("/boe/"):
                    content_type = "text/html; charset=utf-8"
                else:
                    content_type = "text/plain; charset=utf-8"
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    @property
    def base(self) -> str:
        return f"http://127.0.0.1:{self.httpd.server_port}"

    def start(self):
        self.thread.start()

    def stop(self):
        self.httpd.shutdown()
        self.httpd.server_close()
        self.thread.join(timeout=5)


def _read_stat(pid: int):
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return None
    end = text.rfind(")")
    if end < 0:
        return None
    parts = text[end + 2:].split()
    if len(parts) < 15:
        return None
    try:
        ppid = int(parts[1])
        ticks = sum(int(parts[index]) for index in (11, 12, 13, 14))
    except (ValueError, IndexError):
        return None
    return ppid, ticks


def process_tree(pid: int) -> list[int]:
    children = defaultdict(list)
    found = False
    try:
        entries = os.listdir("/proc")
    except OSError:
        return []
    for name in entries:
        if not name.isdigit():
            continue
        parsed = _read_stat(int(name))
        if parsed is None:
            continue
        ppid, _ = parsed
        children[ppid].append(int(name))
        if int(name) == pid:
            found = True
    if not found:
        return []
    out = []
    todo = [pid]
    while todo:
        current = todo.pop()
        out.append(current)
        todo.extend(children.get(current, ()))
    return out


def tree_pss_kib(pid: int, tree=None):
    total = 0
    seen = False
    for child in process_tree(pid) if tree is None else tree:
        try:
            text = Path(f"/proc/{child}/smaps_rollup").read_text()
            match = re.search(r"^Pss:\s+(\d+)\s+kB", text, re.M)
            if match:
                total += int(match.group(1))
                seen = True
                continue
        except OSError:
            pass
        try:
            text = Path(f"/proc/{child}/status").read_text()
            match = re.search(r"^VmRSS:\s+(\d+)\s+kB", text, re.M)
            if match:
                total += int(match.group(1))
                seen = True
        except OSError:
            pass
    return total if seen else None


def tree_cpu_s(pid: int, tree=None):
    ticks = 0
    seen = False
    for child in process_tree(pid) if tree is None else tree:
        parsed = _read_stat(child)
        if parsed is None:
            continue
        ticks += parsed[1]
        seen = True
    return ticks / CLK_TCK if seen else None


class Sampler:
    def __init__(self, pid: int, interval: float):
        self.pid = pid
        self.interval = interval
        self.samples: list[int] = []
        self.cpu_samples: list[float] = []
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def start(self):
        self._thread.start()

    def _sample(self):
        tree = process_tree(self.pid)
        pss = tree_pss_kib(self.pid, tree)
        cpu = tree_cpu_s(self.pid, tree)
        with self._lock:
            if pss is not None:
                self.samples.append(pss)
            if cpu is not None:
                self.cpu_samples.append(cpu)

    def _run(self):
        self._sample()
        while not self._stop.wait(self.interval):
            self._sample()

    def stop(self):
        self._stop.set()
        self._thread.join(timeout=5)

    def reset(self):
        with self._lock:
            self.samples.clear()
            self.cpu_samples.clear()

    def peak(self):
        with self._lock:
            return max(self.samples) if self.samples else None

    def median(self):
        with self._lock:
            return statistics.median(self.samples) if self.samples else None


def allocated_bytes(path: Path) -> int:
    path = Path(path)
    if not path.exists():
        return 0
    if path.is_file():
        try:
            return os.lstat(path).st_blocks * 512
        except OSError:
            return 0
    total = 0
    for root, dirs, files in os.walk(path, followlinks=False):
        for name in files:
            try:
                total += os.lstat(os.path.join(root, name)).st_blocks * 512
            except OSError:
                pass
    return total


class McpClient:
    def __init__(self, cmd, env, timeout):
        self.cmd = cmd
        self.env = env
        self.timeout = timeout
        self.p = None
        self.lines = None
        self.stderr = deque(maxlen=40)
        self.n = 0
        self.pid = None

    def open(self):
        self.p = subprocess.Popen(self.cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, encoding="utf-8",
                                  cwd=PROJECT_ROOT, env=self.env, bufsize=1,
                                  start_new_session=True)
        self.pid = self.p.pid
        self.lines = queue.Queue()

        def pump(stream, q):
            for line in stream:
                q.put(line)
            q.put(None)

        def drain(stream):
            for line in stream:
                self.stderr.append(line.rstrip())

        threading.Thread(target=pump, args=(self.p.stdout, self.lines), daemon=True).start()
        threading.Thread(target=drain, args=(self.p.stderr,), daemon=True).start()

    def send(self, message):
        if self.p is None or self.p.poll() is not None:
            raise ToolError("server not running")
        self.p.stdin.write(json.dumps(message) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params):
        self.n += 1
        self.send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        end = time.monotonic() + self.timeout
        while True:
            try:
                line = self.lines.get(timeout=max(0.01, end - time.monotonic()))
            except queue.Empty:
                raise ToolError(f"timeout after {self.timeout}s") from None
            if line is None:
                raise ToolError("server exited")
            try:
                data = json.loads(line)
            except ValueError:
                continue
            if data.get("id") == self.n:
                if "error" in data:
                    raise ToolError(str(data["error"])[:500])
                return data["result"]

    def initialize(self):
        init = self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                       "clientInfo": {"name": "bench-documents", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        tools = self.rpc("tools/list", {})["tools"]
        return init, tools

    def call(self, tool, arguments):
        result = self.rpc("tools/call", {"name": tool, "arguments": arguments})
        text = "\n".join(item.get("text", "") for item in result.get("content", []))
        if result.get("isError"):
            raise ToolError(text[:500])
        return text

    def dead(self) -> bool:
        return self.p is None or self.p.poll() is not None

    def close(self):
        if self.p is None:
            return
        try:
            self.p.stdin.close()
        except (OSError, ValueError):
            pass
        try:
            self.p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(self.p.pid, signal.SIGKILL)
            except OSError:
                self.p.kill()
            self.p.wait()
        self.p = None


class WorkerClient:
    def __init__(self, cmd, env, timeout):
        self.cmd = cmd
        self.env = env
        self.timeout = timeout
        self.p = None
        self.lines = None
        self.stderr = deque(maxlen=40)
        self.pid = None

    def open(self):
        self.p = subprocess.Popen(self.cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, encoding="utf-8",
                                  cwd=PROJECT_ROOT, env=self.env, bufsize=1,
                                  start_new_session=True)
        self.pid = self.p.pid
        self.lines = queue.Queue()

        def pump(stream, q):
            for line in stream:
                q.put(line)
            q.put(None)

        def drain(stream):
            for line in stream:
                self.stderr.append(line.rstrip())

        threading.Thread(target=pump, args=(self.p.stdout, self.lines), daemon=True).start()
        threading.Thread(target=drain, args=(self.p.stderr,), daemon=True).start()

    def _read(self):
        end = time.monotonic() + self.timeout
        try:
            line = self.lines.get(timeout=max(0.01, end - time.monotonic()))
        except queue.Empty:
            raise ToolError(f"timeout after {self.timeout}s") from None
        if line is None:
            raise ToolError("worker exited")
        try:
            return json.loads(line)
        except ValueError as error:
            raise ToolError(f"bad worker output: {error}") from None

    def initialize(self):
        ready = self._read()
        if not ready.get("ready"):
            raise ToolError(str(ready.get("error") or "worker not ready"))
        return ready

    def call(self, request):
        if self.p is None or self.p.poll() is not None:
            raise ToolError("worker not running")
        self.p.stdin.write(json.dumps(request) + "\n")
        self.p.stdin.flush()
        return self._read()

    def dead(self) -> bool:
        return self.p is None or self.p.poll() is not None

    def close(self):
        if self.p is None:
            return
        try:
            self.p.stdin.close()
        except (OSError, ValueError):
            pass
        try:
            self.p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(self.p.pid, signal.SIGKILL)
            except OSError:
                self.p.kill()
            self.p.wait()
        self.p = None


@dataclass
class ColdResult:
    seconds: float
    cpu_s: float
    peak_pss_kib: object
    returncode: int
    stdout: str
    stderr: str
    timed_out: bool


def run_cold(cmd, env, timeout) -> ColdResult:
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.perf_counter()
    proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True, encoding="utf-8",
                            cwd=PROJECT_ROOT, env=env, start_new_session=True)
    sampler = Sampler(proc.pid, 0.005)
    sampler.start()
    timed_out = False
    try:
        stdout, stderr = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            proc.kill()
        stdout, stderr = proc.communicate()
    seconds = time.perf_counter() - started
    sampler.stop()
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu_s = ((after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime))
    return ColdResult(seconds, cpu_s, sampler.peak(), proc.returncode,
                      stdout or "", stderr or "", timed_out)


def canonical(payload) -> str:
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":"))


def payload_metrics(payload) -> dict:
    text = canonical(payload)
    return {"payload_chars": len(text), "payload_bytes": len(text.encode()),
            "tokens_est": len(text) // 4}


def row_key(row: dict):
    url = str(row.get("pdf") or "")
    match = re.search(r"BOE-B-\d{4}-(\d+)\.pdf", url)
    if match:
        return match.group(1)
    match = re.search(r"BOE-B-\d{4}-(\d+)\.pdf", str(row.get("_source") or ""))
    return match.group(1) if match else None


def score_result(fixtures: fixtures_mod.Fixtures, scenario: fixtures_mod.Scenario,
                 result) -> dict:
    rows = result.get("rows", []) if isinstance(result, dict) else []
    if not isinstance(rows, list):
        rows = []
    by_id = {}
    unknown = []
    for row in rows:
        if not isinstance(row, dict):
            unknown.append(row)
            continue
        doc_id = row_key(row)
        if doc_id in scenario.documents and doc_id not in by_id:
            by_id[doc_id] = row
        else:
            unknown.append(row)
    fields_ok = 0
    titles_ok = 0
    for doc_id in scenario.documents:
        doc = fixtures.docs[doc_id]
        row = by_id.get(doc_id)
        if row is None:
            continue
        for field in FIELDS:
            if row.get(field) == doc.fields[field]:
                fields_ok += 1
        if scenario.expect_title and collapse(str(row.get("titulo") or "")) == doc.title:
            titles_ok += 1
    fields_total = len(scenario.documents) * len(FIELDS)
    titles_total = len(scenario.documents) if scenario.expect_title else 0
    rows_found = len(by_id)
    complete = (rows_found == len(scenario.documents) and not unknown
                and fields_ok == fields_total
                and (titles_total == 0 or titles_ok == titles_total))
    return {
        "complete": complete,
        "rows_expected": len(scenario.documents),
        "rows_found": rows_found,
        "unknown_rows": len(unknown),
        "fields_ok": fields_ok,
        "fields_total": fields_total,
        "titles_ok": titles_ok,
        "titles_expected": titles_total,
    }


def grams(text: str) -> Counter:
    words = re.findall(r"\w+", unicodedata.normalize("NFKC", text).casefold())
    return Counter(zip(*(words[i:] for i in range(5))))


def coverage(result, fixtures: fixtures_mod.Fixtures,
             scenario: fixtures_mod.Scenario) -> dict:
    rows = result.get("rows", []) if isinstance(result, dict) else []
    by_id = {}
    for row in rows if isinstance(rows, list) else []:
        if isinstance(row, dict):
            doc_id = row_key(row)
            if doc_id and doc_id not in by_id:
                by_id[doc_id] = row
    numerator = 0
    denominator = 0
    texts = 0
    for doc_id in scenario.documents:
        doc = fixtures.docs[doc_id]
        reference = grams(doc.body_text)
        denominator += reference.total()
        row = by_id.get(doc_id)
        text = str(row.get("_pdf_text") or "") if row else ""
        if text:
            texts += 1
        numerator += (reference & grams(text)).total()
    return {
        "coverage_num": numerator,
        "coverage_den": denominator,
        "coverage": numerator / denominator if denominator else None,
        "texts_found": texts,
        "texts_expected": len(scenario.documents),
    }


@dataclass
class Engine:
    name: str
    kind: str
    python: Path | None = None
    mode: str | None = None
    chrome: Path | None = None
    binary: Path | None = None
    footprint_paths: list[tuple[str, Path]] = field(default_factory=list)
    footprint: dict = field(default_factory=dict)
    footprint_bytes: int = 0
    versions: dict = field(default_factory=dict)
    available: bool = True
    reason: str = ""

    def cold_cmd(self, scenario, base, recipe, chrome):
        url = scenario.url(base)
        if self.kind == "pirgano":
            return [str(self.binary), "-c", str(recipe["config"]), "scrape", url,
                    "--recipe", str(recipe["speed"])]
        cmd = [str(self.python), str(DEFAULT_WORKER), "--mode", self.mode,
               "--recipe", str(recipe["speed"]), "--url", url]
        if self.mode == "playwright":
            cmd.extend(["--chrome", str(chrome)])
        return cmd

    def warm_cmd(self, recipe, config):
        if self.kind == "pirgano":
            return [str(self.binary), "-c", str(config), "mcp", "--full"]
        cmd = [str(self.python), str(DEFAULT_WORKER), "--mode", self.mode,
               "--recipe", str(recipe)]
        if self.mode == "playwright":
            cmd.extend(["--chrome", str(self.chrome)])
        return cmd


@dataclass
class WarmRuntime:
    engine: Engine
    env: dict
    config: Path
    recipe: Path
    quality_recipe: dict
    timeout: float
    speed_recipe: dict = field(init=False)
    client: object = None
    sampler: Sampler | None = None
    startup_s: float | None = None
    startup_peak_pss_kib: int | None = None
    baseline_pss_kib: int | None = None
    baseline_cpu_s: float | None = None
    context_chars: int | None = None
    ready_versions: dict = field(default_factory=dict)
    restarts: int = 0
    error: str = ""

    def start(self):
        self.speed_recipe = tomllib.loads(self.recipe.read_text())
        started = time.perf_counter()
        if self.engine.kind == "pirgano":
            self.client = McpClient(self.engine.warm_cmd(self.recipe, self.config),
                                    self.env, self.timeout)
            self.client.open()
            self.sampler = Sampler(self.client.pid, 0.05)
            self.sampler.start()
            init, tools = self.client.initialize()
            self.context_chars = (len(json.dumps(tools))
                                  + len(init.get("instructions") or ""))
            self.ready_versions = self.engine.versions
        else:
            self.client = WorkerClient(self.engine.warm_cmd(self.recipe, self.config),
                                       self.env, self.timeout)
            self.client.open()
            self.sampler = Sampler(self.client.pid, 0.05)
            self.sampler.start()
            ready = self.client.initialize()
            self.ready_versions = ready.get("versions") or self.engine.versions
        self.startup_s = time.perf_counter() - started
        self.baseline_pss_kib = tree_pss_kib(self.client.pid)
        self.startup_peak_pss_kib = self.sampler.peak() or self.baseline_pss_kib
        self.baseline_cpu_s = tree_cpu_s(self.client.pid)
        self.sampler.reset()

    def call(self, url: str, text: bool = False):
        if self.client is None or self.client.dead():
            raise ToolError("engine is not running")
        cpu_before = tree_cpu_s(self.client.pid)
        started = time.perf_counter()
        if self.engine.kind == "pirgano":
            content = self.client.call("web_scrape", {
                "url": url,
                "recipe": self.quality_recipe if text else self.speed_recipe,
            })
            result = json.loads(content)
            envelope = {"ok": True, "result": result}
        else:
            envelope = self.client.call({"url": url, "text": text})
        seconds = time.perf_counter() - started
        cpu_after = tree_cpu_s(self.client.pid)
        cpu = None
        if cpu_before is not None and cpu_after is not None:
            cpu = max(0.0, cpu_after - cpu_before)
        pss = tree_pss_kib(self.client.pid)
        return seconds, cpu, envelope, pss

    def close(self):
        if self.client is None:
            return
        run_cpu = None
        if self.client.pid is not None:
            end = tree_cpu_s(self.client.pid)
            if end is not None and self.baseline_cpu_s is not None:
                run_cpu = max(0.0, end - self.baseline_cpu_s)
        if self.sampler is not None:
            self.sampler.stop()
        self.client.close()
        self.client = None
        return run_cpu

    def working_peak(self):
        return self.sampler.peak() if self.sampler else None

    def working_median(self):
        return self.sampler.median() if self.sampler else None

    def working_cpu(self):
        if self.client is None or self.client.pid is None or self.baseline_cpu_s is None:
            return None
        end = tree_cpu_s(self.client.pid)
        return max(0.0, end - self.baseline_cpu_s) if end is not None else None


def parse_worker_envelope(envelope):
    if not isinstance(envelope, dict):
        return None, "invalid worker envelope"
    if not envelope.get("ok"):
        return None, str(envelope.get("error") or "worker error")
    result = envelope.get("result")
    if not isinstance(result, dict):
        return None, "worker result is not an object"
    return result, None


def parse_cold(engine: Engine, cold: ColdResult):
    if cold.timed_out:
        return None, f"timeout after {cold.seconds:.1f}s"
    text = cold.stdout.strip()
    if engine.kind == "pirgano":
        if not text:
            return None, (cold.stderr.strip() or f"exit {cold.returncode}")
        try:
            result = json.loads(text)
        except ValueError as error:
            return None, f"bad json: {error}"
        if not isinstance(result, dict):
            return None, "result is not an object"
        return result, None if cold.returncode == 0 else (cold.stderr.strip() or "partial scrape")
    if not text:
        return None, (cold.stderr.strip() or f"exit {cold.returncode}")
    try:
        envelope = json.loads(text.splitlines()[-1])
    except ValueError as error:
        return None, f"bad json: {error}"
    result, error = parse_worker_envelope(envelope)
    if error:
        return None, error
    return result, None


def stats(values):
    values = [float(value) for value in values if value is not None]
    if not values:
        return None
    values.sort()
    index = min(len(values) - 1, max(0, math.ceil(0.9 * len(values)) - 1))
    return {
        "n": len(values),
        "median": statistics.median(values),
        "mean": statistics.fmean(values),
        "min": values[0],
        "max": values[-1],
        "p90": values[index],
    }


def summarize_rows(rows):
    if not rows:
        return None
    ok_rows = [row for row in rows if row.get("ok")]
    return {
        "n": len(rows),
        "ok_rate": len(ok_rows) / len(rows),
        "seconds": stats([row.get("seconds") for row in rows]),
        "cpu_s": stats([row.get("cpu_s") for row in ok_rows]),
        "peak_pss_kib": stats([row.get("peak_pss_kib") for row in ok_rows]),
        "pss_kib": stats([row.get("pss_kib") for row in ok_rows]),
        "payload_bytes": stats([row.get("payload_bytes") for row in ok_rows]),
        "tokens_est": stats([row.get("tokens_est") for row in ok_rows]),
    }


def summarize_quality(rows):
    if not rows:
        return None
    total = {
        "scenarios": len(rows),
        "rows_found": 0,
        "rows_expected": 0,
        "unknown_rows": 0,
        "fields_ok": 0,
        "fields_total": 0,
        "titles_ok": 0,
        "titles_expected": 0,
        "complete_scenarios": 0,
        "coverage_num": 0,
        "coverage_den": 0,
        "texts_found": 0,
        "texts_expected": 0,
    }
    for row in rows:
        score = row.get("quality") or {}
        for key in ("rows_found", "rows_expected", "unknown_rows", "fields_ok",
                    "fields_total", "titles_ok", "titles_expected",
                    "coverage_num", "coverage_den", "texts_found", "texts_expected"):
            total[key] += int(score.get(key) or 0)
        if score.get("complete"):
            total["complete_scenarios"] += 1
    total["coverage"] = (total["coverage_num"] / total["coverage_den"]
                         if total["coverage_den"] else None)
    return total


def rotate(items, seed):
    items = list(items)
    random.Random(seed).shuffle(items)
    return items


def format_bytes(value):
    if value is None:
        return "n/a"
    value = float(value)
    for unit in ("B", "KiB", "MiB", "GiB"):
        if value < 1024 or unit == "GiB":
            return f"{value:.1f} {unit}"
        value /= 1024
    return f"{value:.1f} GiB"


def format_kib(value):
    return format_bytes(None if value is None else float(value) * 1024)


def summary_markdown(meta, metrics) -> str:
    lines = ["# Document benchmark summary", ""]
    lines.append(f"Generated {meta['finished_utc']} · seed {meta['settings']['seed']} · "
                 f"cold rounds {meta['settings']['cold_rounds']} · warm rounds "
                 f"{meta['settings']['warm_rounds']} · warmup {meta['settings']['warmup']}")
    lines.append("")
    lines.append("## Engine footprint and startup")
    lines.append("")
    lines.append("| Engine | Footprint | Startup s | Context tokens |")
    lines.append("|---|---:|---:|---:|")
    for engine in metrics["engines"]:
        startup = engine.get("startup_s")
        context = engine.get("context_tokens_est")
        lines.append(f"| {engine['name']} | {format_bytes(engine.get('footprint_bytes'))} | "
                     f"{startup:.3f} | {context if context is not None else 'n/a'} |"
                     if startup is not None else
                     f"| {engine['name']} | {format_bytes(engine.get('footprint_bytes'))} | n/a | "
                     f"{context if context is not None else 'n/a'} |")
    lines.append("")
    lines.append("## Cold: fresh process per request")
    lines.append("")
    lines.append("| Engine | n | ok | median s | p90 s | CPU s | peak PSS | payload | tokens |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for engine in metrics["engines"]:
        cold = engine.get("cold")
        if not cold:
            continue
        seconds = cold["seconds"] or {}
        lines.append(f"| {engine['name']} | {cold['n']} | {cold['ok_rate']:.0%} | "
                     f"{seconds.get('median', 0):.3f} | {seconds.get('p90', 0):.3f} | "
                     f"{(cold['cpu_s'] or {}).get('median', 0):.3f} | "
                     f"{format_kib((cold['peak_pss_kib'] or {}).get('median'))} | "
                     f"{format_bytes((cold['payload_bytes'] or {}).get('median'))} | "
                     f"{(cold['tokens_est'] or {}).get('median', 0):.0f} |")
    lines.append("")
    lines.append("## Warm: persistent process")
    lines.append("")
    lines.append("| Engine | n | ok | median s | p90 s | CPU s | working PSS | payload | tokens |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for engine in metrics["engines"]:
        warm = engine.get("warm")
        if not warm:
            continue
        seconds = warm["seconds"] or {}
        lines.append(f"| {engine['name']} | {warm['n']} | {warm['ok_rate']:.0%} | "
                     f"{seconds.get('median', 0):.3f} | {seconds.get('p90', 0):.3f} | "
                     f"{(warm['cpu_s'] or {}).get('median', 0):.3f} | "
                     f"{format_kib(engine.get('working_peak_pss_kib'))} | "
                     f"{format_bytes((warm['payload_bytes'] or {}).get('median'))} | "
                     f"{(warm['tokens_est'] or {}).get('median', 0):.0f} |")
    lines.append("")
    lines.append("## Quality")
    lines.append("")
    lines.append("| Engine | complete | rows | fields | titles | coverage |")
    lines.append("|---|---:|---:|---:|---:|---:|")
    for engine in metrics["engines"]:
        quality = engine.get("quality")
        if not quality:
            continue
        coverage_value = quality.get("coverage")
        lines.append(f"| {engine['name']} | {quality['complete_scenarios']}/{quality['scenarios']} | "
                     f"{quality['rows_found']}/{quality['rows_expected']} | "
                     f"{quality['fields_ok']}/{quality['fields_total']} | "
                     f"{quality['titles_ok']}/{quality['titles_expected']} | "
                     f"{coverage_value:.2%} |" if coverage_value is not None else
                     f"| {engine['name']} | {quality['complete_scenarios']}/{quality['scenarios']} | "
                     f"{quality['rows_found']}/{quality['rows_expected']} | "
                     f"{quality['fields_ok']}/{quality['fields_total']} | "
                     f"{quality['titles_ok']}/{quality['titles_expected']} | n/a |")
    lines.append("")
    if meta.get("warnings"):
        lines.append("## Warnings")
        lines.append("")
        for warning in meta["warnings"]:
            lines.append(f"- {warning}")
        lines.append("")
    return "\n".join(lines)


def detect_chrome(explicit):
    if explicit:
        path = Path(explicit).expanduser()
        return path if path.is_file() else None
    roots = [Path.home() / ".cache" / "ms-playwright",
             Path("/root/.cache/ms-playwright")]
    candidates = []
    for root in roots:
        try:
            if not root.is_dir():
                continue
            candidates.extend(root.glob(
                "chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell"))
            candidates.extend(root.glob("chromium-*/chrome-linux64/chrome"))
        except OSError:
            continue
    if not candidates:
        return None
    return sorted(candidates, key=lambda path: path.as_posix())[-1]


def probe_python(python: Path, modules) -> bool:
    code = "import " + ", ".join(modules)
    try:
        result = subprocess.run([str(python), "-B", "-c", code], capture_output=True,
                                timeout=20, cwd=PROJECT_ROOT,
                                env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"})
    except (OSError, subprocess.TimeoutExpired):
        return False
    return result.returncode == 0


def detect_engines(args, warnings):
    engines = []
    binary = Path(args.bin or DEFAULT_BIN).resolve()
    if binary.is_file():
        engine = Engine("pirgano", "pirgano", binary=binary,
                        footprint_paths=[("binary", binary)])
        try:
            version = subprocess.run([str(binary), "--version"], capture_output=True,
                                     text=True, timeout=20, cwd=PROJECT_ROOT)
            engine.versions = {"pirgano": version.stdout.strip() or version.stderr.strip()}
        except (OSError, subprocess.TimeoutExpired):
            engine.versions = {"pirgano": "unknown"}
        engines.append(engine)
    else:
        warnings.append("Pirgano binary not found")

    specs = [
        ("python", "plain", "python", args.python,
         os.environ.get("BENCH_DOCUMENTS_PYTHON"),
         ("requests", "bs4", "pypdf")),
        ("langchain", "chain", "langchain", args.langchain,
         os.environ.get("BENCH_DOCUMENTS_LANGCHAIN"),
         ("requests", "bs4", "pypdf", "langchain_core")),
        ("playwright", "browser", "playwright", args.playwright,
         os.environ.get("BENCH_DOCUMENTS_PLAYWRIGHT"),
         ("pypdf", "playwright")),
    ]
    for name, _label, mode, explicit, env_value, modules in specs:
        if args.engines and name not in {v.strip() for v in args.engines.split(",")}:
            continue
        candidates = [explicit, env_value,
                      sys.executable if explicit is None and env_value is None else None]
        python_path = None
        for candidate in candidates:
            if not candidate:
                continue
            path = Path(candidate).expanduser()
            if path.is_file() and probe_python(path, modules):
                python_path = path
                break
        if python_path is None:
            warnings.append(f"{name} skipped: no Python with {', '.join(modules)}")
            continue
        engine = Engine(name, "worker", python=python_path, mode=mode)
        venv_root = python_path.parent.parent if python_path.parent.name == "bin" else python_path.parent
        isolated = (venv_root / "pyvenv.cfg").is_file()
        if isolated:
            engine.footprint_paths = [("venv", venv_root)]
        else:
            warnings.append(f"{name} has a shared interpreter, dependency footprint unavailable")
        try:
            versions = subprocess.run([str(python_path), "-B", str(DEFAULT_WORKER),
                                       "--mode", mode, "--recipe",
                                       str(fixtures_mod.RECIPE_PATH), "--versions"],
                                      capture_output=True, text=True, timeout=20,
                                      cwd=PROJECT_ROOT)
            engine.versions = json.loads(versions.stdout) if versions.returncode == 0 else {}
        except (OSError, ValueError, subprocess.TimeoutExpired):
            engine.versions = {}
        if mode == "playwright":
            chrome = detect_chrome(args.chrome or os.environ.get("BENCH_DOCUMENTS_CHROME"))
            if not chrome:
                warnings.append("playwright skipped: Chromium not found")
                continue
            engine.chrome = chrome
            engine.footprint_paths.append(("browser", chrome.parent))
            try:
                chrome_version = subprocess.run([str(chrome), "--version"], capture_output=True,
                                                text=True, timeout=20)
                engine.versions["chromium"] = (chrome_version.stdout or
                                               chrome_version.stderr).strip()
            except (OSError, subprocess.TimeoutExpired):
                engine.versions["chromium"] = "unknown"
        engines.append(engine)
    selected = {name.strip() for name in args.engines.split(",") if name.strip()} if args.engines else None
    if selected:
        unknown = selected - {engine.name for engine in engines}
        for name in sorted(unknown):
            warnings.append(f"{name} requested but not available")
        engines = [engine for engine in engines if engine.name in selected]
    for engine in engines:
        engine.footprint = {name: allocated_bytes(path)
                            for name, path in engine.footprint_paths}
        engine.footprint_bytes = sum(engine.footprint.values()) if engine.footprint else None
    return engines


def ensure_out(path, force):
    if path is None:
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        path = Path(tempfile.gettempdir()) / f"bench-documents-{stamp}"
    path = path.resolve()
    if path.exists() and any(path.iterdir()) and not force:
        raise BenchError(f"output directory is not empty: {path}")
    path.mkdir(parents=True, exist_ok=True)
    return path


def write_json(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", default=str(DEFAULT_BIN), help="existing Pirgano binary")
    parser.add_argument("--fixtures", type=Path, default=DEFAULT_FIXTURES)
    parser.add_argument("--out", type=Path, help="output directory (default: a fresh temp dir)")
    parser.add_argument("--force", action="store_true", help="allow a non-empty output directory")
    parser.add_argument("--engines", help="comma-separated: pirgano,python,langchain,playwright")
    parser.add_argument("--python", help="Python interpreter with requests, bs4 and pypdf")
    parser.add_argument("--langchain", help="Python interpreter with langchain-core and the Python deps")
    parser.add_argument("--playwright", help="Python interpreter with playwright and pypdf")
    parser.add_argument("--chrome", help="Chromium or headless-shell executable")
    parser.add_argument("--cold-rounds", type=int, default=3)
    parser.add_argument("--warm-rounds", type=int, default=5)
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=60.0, help="per-call timeout in seconds")
    parser.add_argument("--cold-timeout", type=float, default=120.0,
                        help="fresh-process timeout in seconds")
    parser.add_argument("--skip-cold", action="store_true")
    parser.add_argument("--skip-warm", action="store_true")
    parser.add_argument("--skip-quality", action="store_true")
    parser.add_argument("--no-results", action="store_true", help="omit result payloads from rows.jsonl")
    args = parser.parse_args(argv)
    if args.cold_rounds < 0 or args.warm_rounds < 0 or args.warmup < 0:
        parser.error("round counts and warmup must be non-negative")
    warnings = []
    started_utc = utc_now()
    started = time.perf_counter()
    try:
        fixtures = fixtures_mod.load_fixtures(args.fixtures)
        out = ensure_out(args.out, args.force)
        engines = detect_engines(args, warnings)
        if not engines:
            raise BenchError("no engines available")
        if args.skip_cold:
            for engine in engines:
                engine.cold_enabled = False
        if args.skip_warm and not args.skip_quality:
            warnings.append("quality skipped because warm engines are disabled")
            args.skip_quality = True
        server = FixtureServer(fixtures)
        server.start()
        runtime_dir = Path(tempfile.mkdtemp(prefix="bench-documents-runtime-"))
        home = runtime_dir / "home"
        home.mkdir()
        config = runtime_dir / "config.toml"
        config.write_text("[general]\nkeyless=true\n[fetch]\nallow_private_ips=true\n"
                          "per_domain_rps=1000\n")
        quality_recipe_path = runtime_dir / "recipe-text.toml"
        quality_recipe_path.write_text("text_chars=" + str(TEXT_LIMIT) + "\n"
                                       + fixtures_mod.RECIPE_PATH.read_text())
        quality_recipe = tomllib.loads(quality_recipe_path.read_text())
        env = {
            "HOME": str(home),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "PYTHONDONTWRITEBYTECODE": "1",
            "PIRGANO_KEYLESS": "1",
            "NO_COLOR": "1",
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "TMPDIR": str(runtime_dir),
            "HTTP_PROXY": "",
            "HTTPS_PROXY": "",
            "ALL_PROXY": "",
            "NO_PROXY": "127.0.0.1,localhost,::1",
            "no_proxy": "127.0.0.1,localhost,::1",
        }
        for directory in (home / ".cache", home / ".config"):
            directory.mkdir(parents=True, exist_ok=True)
        recipes = {"config": config, "speed": fixtures_mod.RECIPE_PATH,
                   "quality": quality_recipe_path}
        cold_engines = [] if args.skip_cold else engines
        warm_engines = [] if args.skip_warm else engines
        rows = []
        quality_rows = []
        rows_path = out / "rows.jsonl"
        quality_path = out / "quality.jsonl"
        rows_stream = rows_path.open("w")
        quality_stream = quality_path.open("w")
        runtimes = {}
        meta_engines = {engine.name: {
            "name": engine.name,
            "kind": engine.kind,
            "mode": engine.mode,
            "versions": engine.versions,
            "footprint": engine.footprint,
            "footprint_bytes": engine.footprint_bytes,
            "startup_s": None,
            "startup_peak_pss_kib": None,
            "baseline_pss_kib": None,
            "working_peak_pss_kib": None,
            "working_median_pss_kib": None,
            "run_cpu_s": None,
            "context_chars": None,
            "context_tokens_est": None,
            "restarts": 0,
            "error": "",
        } for engine in engines}

        def record(row, stream):
            if stream is rows_stream:
                rows.append(row)
            payload = row
            if args.no_results and "result" in payload:
                payload = {key: value for key, value in payload.items() if key != "result"}
            stream.write(json.dumps(payload, ensure_ascii=False) + "\n")
            stream.flush()

        def cold_row(engine, scenario, round_number):
            url = scenario.url(server.base)
            cold = run_cold(engine.cold_cmd(scenario, server.base, recipes, engine.chrome),
                            env, args.cold_timeout)
            result, error = parse_cold(engine, cold)
            quality = score_result(fixtures, scenario, result) if result else None
            metrics = payload_metrics(result) if result else {"payload_chars": 0,
                                                              "payload_bytes": 0,
                                                              "tokens_est": 0}
            row = {
                "engine": engine.name,
                "mode": "cold",
                "scenario": scenario.name,
                "kind": scenario.kind,
                "round": round_number,
                "ok": error is None,
                "seconds": cold.seconds,
                "cpu_s": cold.cpu_s,
                "peak_pss_kib": cold.peak_pss_kib,
                "returncode": cold.returncode,
                "error": error,
                "quality": quality,
                **metrics,
            }
            if not args.no_results and result is not None:
                row["result"] = result
            return row

        def warm_row(engine, scenario, round_number, text, runtime):
            url = scenario.url(server.base)
            try:
                seconds, cpu, envelope, pss = runtime.call(url, text=text)
                result, error = parse_worker_envelope(envelope)
                if result is None and engine.kind == "pirgano":
                    result = envelope.get("result") if isinstance(envelope, dict) else None
                    if result is not None:
                        error = None
            except ToolError as failure:
                seconds, cpu, pss = None, None, None
                result, error = None, str(failure)
            quality = score_result(fixtures, scenario, result) if result else None
            coverage_score = coverage(result, fixtures, scenario) if result and text else None
            if quality is not None and coverage_score is not None:
                quality.update(coverage_score)
            metrics = payload_metrics(result) if result else {"payload_chars": 0,
                                                              "payload_bytes": 0,
                                                              "tokens_est": 0}
            row = {
                "engine": engine.name,
                "mode": "warm",
                "scenario": scenario.name,
                "kind": scenario.kind,
                "round": round_number,
                "ok": error is None,
                "seconds": seconds,
                "cpu_s": cpu,
                "pss_kib": pss,
                "error": error,
                "quality": quality,
                **metrics,
                "text": text,
            }
            if not args.no_results and result is not None:
                row["result"] = result
            return row

        try:
            if cold_engines and args.cold_rounds:
                for round_number in range(args.cold_rounds):
                    for scenario in rotate(fixtures.scenarios, args.seed + round_number):
                        for engine in rotate(cold_engines, args.seed + 100 + round_number):
                            row = cold_row(engine, scenario, round_number)
                            record(row, rows_stream)
                            print(f"cold {engine.name:<10} {scenario.name:<20} "
                                  f"{row['seconds']:.3f}s ok={row['ok']}", flush=True)
            if warm_engines and (args.warm_rounds or not args.skip_quality):
                for engine in warm_engines:
                    runtime = WarmRuntime(engine, env, config, fixtures_mod.RECIPE_PATH,
                                          quality_recipe, args.timeout)
                    try:
                        runtime.start()
                    except (OSError, ToolError) as failure:
                        meta_engines[engine.name]["error"] = str(failure)
                        warnings.append(f"{engine.name} warm startup failed: {failure}")
                        continue
                    runtimes[engine.name] = runtime
                    meta = meta_engines[engine.name]
                    meta.update({
                        "startup_s": runtime.startup_s,
                        "startup_peak_pss_kib": runtime.startup_peak_pss_kib,
                        "baseline_pss_kib": runtime.baseline_pss_kib,
                        "context_chars": runtime.context_chars,
                        "context_tokens_est": (runtime.context_chars // 4
                                               if runtime.context_chars is not None else None),
                        "ready_versions": runtime.ready_versions,
                    })
                    print(f"warm {engine.name:<10} started in {runtime.startup_s:.3f}s",
                          flush=True)
                warm_order = [runtimes[name] for name in runtimes]
                if warm_order and args.warmup:
                    warmup_scenario = fixtures.scenarios[0]
                    for runtime in warm_order:
                        for _ in range(args.warmup):
                            try:
                                runtime.call(warmup_scenario.url(server.base))
                            except ToolError as failure:
                                warnings.append(f"{runtime.engine.name} warmup failed: {failure}")
                if warm_order and args.warm_rounds:
                    for round_number in range(args.warm_rounds):
                        for scenario in rotate(fixtures.scenarios, args.seed + 200 + round_number):
                            for runtime in rotate(warm_order, args.seed + 300 + round_number):
                                row = warm_row(runtime.engine, scenario, round_number, False, runtime)
                                record(row, rows_stream)
                                print(f"warm {runtime.engine.name:<10} {scenario.name:<20} "
                                      f"{row['seconds'] if row['seconds'] is not None else float('nan'):.3f}s "
                                      f"ok={row['ok']}", flush=True)
                for runtime in warm_order:
                    name = runtime.engine.name
                    meta = meta_engines[name]
                    meta["working_peak_pss_kib"] = runtime.working_peak()
                    meta["working_median_pss_kib"] = runtime.working_median()
                    meta["run_cpu_s"] = runtime.working_cpu()
                    meta["restarts"] = runtime.restarts
                if warm_order and not args.skip_quality:
                    for runtime in warm_order:
                        engine = runtime.engine
                        for scenario in rotate(fixtures.scenarios, args.seed + 400):
                            row = warm_row(engine, scenario, 0, True, runtime)
                            quality_rows.append(row)
                            quality_stream.write(json.dumps(
                                {key: value for key, value in row.items() if key != "result"},
                                ensure_ascii=False) + "\n")
                            quality_stream.flush()
                        print(f"quality {engine.name:<10} done", flush=True)
                for runtime in warm_order:
                    runtime.close()
            rows_stream.close()
            quality_stream.close()
        finally:
            for runtime in runtimes.values():
                try:
                    runtime.close()
                except Exception:
                    pass
            rows_stream.close()
            quality_stream.close()
            server.stop()
            shutil.rmtree(runtime_dir, ignore_errors=True)
        by_engine = {engine.name: [] for engine in engines}
        for row in rows:
            by_engine.setdefault(row["engine"], []).append(row)
        quality_by_engine = {engine.name: [] for engine in engines}
        for row in quality_rows:
            quality_by_engine.setdefault(row["engine"], []).append(row)
        metrics = {"schema": SCHEMA, "engines": []}
        for engine in engines:
            engine_rows = by_engine.get(engine.name, [])
            cold = summarize_rows([row for row in engine_rows if row["mode"] == "cold"])
            warm = summarize_rows([row for row in engine_rows if row["mode"] == "warm"])
            quality_source = quality_by_engine.get(engine.name)
            if not quality_source:
                seen = set()
                quality_source = []
                for row in engine_rows:
                    if row["scenario"] not in seen:
                        seen.add(row["scenario"])
                        quality_source.append(row)
            quality = summarize_quality(quality_source)
            by_scenario = {}
            for row in engine_rows:
                by_scenario.setdefault((row["mode"], row["scenario"]), []).append(row)
            scenario_summary = []
            for (mode, scenario), group in sorted(by_scenario.items()):
                scenario_summary.append({
                    "mode": mode,
                    "scenario": scenario,
                    "ok_rate": sum(1 for row in group if row["ok"]) / len(group),
                    "seconds": stats([row.get("seconds") for row in group]),
                    "cpu_s": stats([row.get("cpu_s") for row in group if row["ok"]]),
                    "peak_pss_kib": stats([row.get("peak_pss_kib") for row in group if row["ok"]]),
                    "payload_bytes": stats([row.get("payload_bytes") for row in group if row["ok"]]),
                    "tokens_est": stats([row.get("tokens_est") for row in group if row["ok"]]),
                })
            meta = meta_engines[engine.name]
            entry = {
                "name": engine.name,
                "kind": engine.kind,
                "mode": engine.mode,
                "versions": engine.versions,
                "footprint": engine.footprint,
                "footprint_bytes": engine.footprint_bytes,
                "cold": cold,
                "warm": warm,
                "quality": quality,
                "by_scenario": scenario_summary,
                **{key: value for key, value in meta.items()
                   if key not in {"name", "kind", "mode", "versions", "footprint",
                                  "footprint_bytes"}},
            }
            errors = Counter(row["error"] for row in engine_rows if row.get("error"))
            entry["errors"] = [{"error": error, "count": count}
                               for error, count in errors.most_common()]
            metrics["engines"].append(entry)
        finished_utc = utc_now()
        meta = {
            "schema": SCHEMA,
            "benchmark_version": BENCH_VERSION,
            "started_utc": started_utc,
            "finished_utc": finished_utc,
            "duration_s": time.perf_counter() - started,
            "machine": {
                "system": platform.system(),
                "release": platform.release(),
                "machine": platform.machine(),
                "cpu_count": os.cpu_count(),
                "python": platform.python_version(),
            },
            "settings": {
                "seed": args.seed,
                "cold_rounds": args.cold_rounds,
                "warm_rounds": args.warm_rounds,
                "warmup": args.warmup,
                "timeout_s": args.timeout,
                "cold_timeout_s": args.cold_timeout,
                "text_limit": TEXT_LIMIT,
                "engines": [engine.name for engine in engines],
            },
            "hashes": {
                "binary": sha256(Path(args.bin).resolve()) if Path(args.bin).is_file() else None,
                "recipe": fixtures.recipe_sha256,
                "fixtures": {name: item["sha256"]
                             for name, item in fixtures.manifest["files"].items()},
                "scripts": {
                    "harness": sha256(Path(__file__)),
                    "worker": sha256(DEFAULT_WORKER),
                    "fixtures": sha256(Path(__file__).with_name("bench_documents_fixtures.py")),
                },
            },
            "fixtures": {
                "documents": [doc.id for doc in fixtures.docs.values()],
                "listings": [listing.name for listing in fixtures.listings],
                "scenarios": [scenario.name for scenario in fixtures.scenarios],
                "source": fixtures.reference.get("source"),
            },
            "server": {
                "requests": dict(server.requests),
                "total": sum(server.requests.values()),
            },
            "warnings": warnings,
            "limits": [
                "Five notices and two complete daily listings; exact-string rubric.",
                "Loopback HTTP only; no external network, robots variation or rate limits.",
                "PSS is sampled, not a hard maximum; very short cold processes may be undercounted.",
                "Token counts are characters // 4, not a tokenizer.",
                "Coverage is lexical five-word overlap with the official HTML body.",
                "Playwright uses pypdf and disables JavaScript and page subresources.",
            ],
        }
        write_json(out / "meta.json", meta)
        write_json(out / "summary.json", metrics)
        (out / "summary.md").write_text(summary_markdown(meta, metrics))
        errors = ([row for row in rows if not row.get("ok")]
                  + [row for row in quality_rows if not row.get("ok")])
        print(f"results in {out}")
        print(f"{len(rows)} timed rows, {len(quality_rows)} quality rows, "
              f"{len(errors)} failed rows")
        return 1 if errors else 0
    except (BenchError, fixtures_mod.FixtureError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
