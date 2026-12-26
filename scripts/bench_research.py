#!/usr/bin/env python3
"""Reproducible local benchmark for Pírgano startup, search, extraction and research.

Everything stays on loopback. The search provider is an HTTP plugin named
`simulated_search` and the model is an OpenAI-compatible local server named
`simulated-cauce` implemented in this script; neither contacts the internet.
The script reports medians, request counts per invocation, sampled process-tree
peak RSS and peak child count. Run it with the release binaries and matching
flags recorded in the report.

Temporary files honor TMPDIR. Example:

  TMPDIR="$HOME/.cache/pirgano-research/bench-tmp" \
    python3 scripts/bench_research.py \
      --main "$HOME/.cache/pirgano-research/bin/pirgano-main" \
      --prev "$HOME/.cache/pirgano-research/bin/pirgano-v040-pre" \
      --new "$HOME/.cache/pirgano-research/bin/pirgano-v040" \
      --out "$HOME/.cache/pirgano-research/bench.json"
"""

import argparse
import hashlib
import http.server
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import urlparse

PAGE_HEAD = "Historia del Imperio Romano"
PAGE_SENTENCE_1 = (
    "El Imperio Romano se extendió desde el año 27 a. C. hasta el 476 d. C. "
    "en occidente."
)
PAGE_SENTENCE_2 = "La ciudad de Roma fue su centro político durante siglos."
HTML_PAGE = (
    "<html><head><title>Historia del Imperio Romano</title></head><body><article>"
    f"<h1>Historia del Imperio Romano</h1><p>{PAGE_SENTENCE_1} {PAGE_SENTENCE_2}</p>"
    "</article></body></html>"
)


def synthetic_html(tag: int, paragraphs: int = 800) -> str:
    body = " ".join(
        f"<p>Paragraph {i} of synthetic document {tag} has ordinary words and numbers {1000 + i}.</p>"
        for i in range(paragraphs)
    )
    return (
        f"<html><head><title>Synthetic page {tag}</title></head><body><article>"
        f"<h1>Synthetic page {tag}</h1>{body}</article></body></html>"
    )


def sample_pdf(text: str) -> bytes:
    stream = f"BT /F1 14 Tf 50 700 Td (Total: {text} EUR) Tj ET"
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
        "/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        f"<< /Length {len(stream)} >>\nstream\n{stream}\nendstream",
    ]
    data = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data.extend(f"{index} 0 obj\n{obj}\nendobj\n".encode())
    xref = len(data)
    data.extend(f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode())
    for offset in offsets:
        data.extend(f"{offset:010d} 00000 n \n".encode())
    data.extend(
        f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    )
    return bytes(data)


def fake_model(system: str, user: str, counts: dict) -> str:
    if "You extract verifiable research facts" in system:
        with SERVER_LOCK:
            counts["model_extract"] = counts.get("model_extract", 0) + 1
        if "/page" in user:
            return json.dumps(
                {
                    "facts": [
                        {
                            "topic": "inicio",
                            "claim": "El Imperio Romano se extendió entre el año 27 a. C. y el 476 d. C.",
                            "quote": PAGE_SENTENCE_1,
                            "confidence": "high",
                        },
                        {
                            "topic": "capital",
                            "claim": "Roma fue el centro político del Imperio durante siglos.",
                            "quote": PAGE_SENTENCE_2,
                            "confidence": "high",
                        },
                    ]
                },
                ensure_ascii=False,
            )
        return json.dumps({"facts": []})
    if "You check verified research facts" in system:
        with SERVER_LOCK:
            counts["model_contradiction"] = counts.get("model_contradiction", 0) + 1
        return json.dumps({"contradictions": []})
    if "You are a careful research analyst" in system:
        with SERVER_LOCK:
            counts["model_synthesis"] = counts.get("model_synthesis", 0) + 1
        return json.dumps(
            {
                "title": PAGE_HEAD,
                "summary": (
                    f"{PAGE_SENTENCE_1} [F1]. {PAGE_SENTENCE_2} [F2]."
                ),
                "paragraphs": [
                    f"{PAGE_SENTENCE_1} [F1], con Roma como centro político durante siglos [F2]."
                ],
            }
        )
    with SERVER_LOCK:
        counts["model_other"] = counts.get("model_other", 0) + 1
    return json.dumps({"facts": []})


SERVER_LOCK = threading.Lock()
SERVER_COUNTS = {}
SERVER_PORT = 0


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _send(self, status: int, body: bytes, content_type: str):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urlparse(self.path).path
        with SERVER_LOCK:
            if path == "/robots.txt":
                SERVER_COUNTS["robots"] = SERVER_COUNTS.get("robots", 0) + 1
            elif path.startswith("/multi/"):
                SERVER_COUNTS["page"] = SERVER_COUNTS.get("page", 0) + 1
            elif path in ("/page", "/document"):
                SERVER_COUNTS["page"] = SERVER_COUNTS.get("page", 0) + 1
            elif path == "/sample.pdf":
                SERVER_COUNTS["pdf"] = SERVER_COUNTS.get("pdf", 0) + 1
        if path == "/robots.txt":
            self._send(200, b"User-agent: *\nAllow: /\n", "text/plain")
        elif path == "/page":
            self._send(200, HTML_PAGE.encode(), "text/html; charset=utf-8")
        elif path == "/document":
            self._send(
                200,
                synthetic_html(0, 800).encode(),
                "text/html; charset=utf-8",
            )
        elif path.startswith("/multi/"):
            try:
                tag = int(path.split("/")[-1])
            except ValueError:
                tag = 0
            self._send(
                200,
                synthetic_html(tag, 200).encode(),
                "text/html; charset=utf-8",
            )
        elif path == "/sample.pdf":
            self._send(200, sample_pdf("12345 and enough words"), "application/pdf")
        else:
            self._send(404, b"missing", "text/plain")

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw.decode("utf-8"))
        except Exception:
            self._send(400, b"bad json", "text/plain")
            return
        path = urlparse(self.path).path
        if path == "/search":
            with SERVER_LOCK:
                SERVER_COUNTS["search"] = SERVER_COUNTS.get("search", 0) + 1
                queries = SERVER_COUNTS.setdefault("search_queries", [])
                queries.append(body.get("query", ""))
            hit_url = f"http://127.0.0.1:{SERVER_PORT}/page"
            payload = {
                "hits": [
                    {
                        "url": hit_url,
                        "title": PAGE_HEAD,
                        "snippet": PAGE_SENTENCE_1,
                    }
                ]
            }
            self._send(
                200,
                json.dumps(payload).encode(),
                "application/json",
            )
        elif path == "/v1/chat/completions":
            messages = body.get("messages", [])
            system = next(
                (m.get("content", "") for m in messages if m.get("role") == "system"),
                "",
            )
            user = next(
                (m.get("content", "") for m in messages if m.get("role") == "user"),
                "",
            )
            with SERVER_LOCK:
                SERVER_COUNTS["model"] = SERVER_COUNTS.get("model", 0) + 1
            content = fake_model(system, user, SERVER_COUNTS)
            payload = {
                "choices": [
                    {"message": {"role": "assistant", "content": content}}
                ]
            }
            self._send(200, json.dumps(payload).encode(), "application/json")
        else:
            self._send(404, b"missing", "text/plain")


class BenchmarkHTTPServer(http.server.ThreadingHTTPServer):
    # Do not let the default listen backlog (5) turn 8 simultaneous local
    # requests into a one-second SYN retransmission in the benchmark.
    request_queue_size = 128
    daemon_threads = True


class LocalServer:
    def __init__(self):
        self.httpd = BenchmarkHTTPServer(("127.0.0.1", 0), Handler)
        global SERVER_PORT
        SERVER_PORT = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()
        self.thread.join(timeout=5)


def reset_counts():
    with SERVER_LOCK:
        SERVER_COUNTS.clear()


def snapshot_counts():
    with SERVER_LOCK:
        return {
            key: (list(value) if isinstance(value, list) else value)
            for key, value in SERVER_COUNTS.items()
        }


def request_delta(before, after):
    delta = {}
    for key, value in after.items():
        if key == "search_queries":
            continue
        old = before.get(key, 0)
        if isinstance(value, int) and value != old:
            delta[key] = value - old
    return delta


def write_config(path: Path, offline: bool, cache_dir: Path | None = None) -> Path:
    plugin = "http://127.0.0.1:1/search" if offline else f"http://127.0.0.1:{SERVER_PORT}/search"
    cauce = "http://127.0.0.1:1/v1" if offline else f"http://127.0.0.1:{SERVER_PORT}/v1"
    config = f"""
[general]
user_agent = "pirgano-benchmark/1.0"

[fetch]
allow_private_ips = true
per_domain_rps = 1000
max_concurrency = 8
timeout_ms = 8000
respect_robots = true
cache_ttl_secs = 3600

[search]
provider_timeout_ms = 1000

[[providers.http_plugins]]
name = "simulated_search"
url = "{plugin}"

[research]
engine = "cauce"
cauce_base_url = "{cauce}"
cauce_model = "simulated-cauce"
timeout_secs = 20
max_concurrent_reads = 2
max_concurrent_models = 2
"""
    path.write_text(config)
    return path


def make_env(root: Path, cache_dir: Path | None) -> dict:
    home = root / "home"
    home.mkdir(parents=True, exist_ok=True)
    for name in ("xdg-config", "xdg-cache"):
        (root / name).mkdir(parents=True, exist_ok=True)
    env = {
        "PATH": "/usr/local/bin:/usr/bin:/bin",
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(root / "xdg-config"),
        "XDG_CACHE_HOME": str(root / "xdg-cache"),
        "PIRGANO_KEYLESS": "1",
        "LC_ALL": "C.UTF-8",
    }
    if cache_dir is not None:
        cache_dir.mkdir(parents=True, exist_ok=True)
        env["PIRGANO_CACHE_DIR"] = str(cache_dir)
    return env


def run_command(binary: Path, args: list[str], env: dict, timeout: float = 60.0):
    started = time.perf_counter_ns()
    result = subprocess.run(
        [str(binary)] + args,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )
    elapsed_ms = (time.perf_counter_ns() - started) / 1_000_000.0
    if result.returncode != 0:
        raise RuntimeError(
            f"{binary.name} {' '.join(args)} failed ({result.returncode}): "
            f"{result.stderr.decode(errors='replace')[:500]}"
        )
    return elapsed_ms, result.stdout, result.stderr


def latency_stats(samples):
    ordered = sorted(samples)
    return {
        "n": len(samples),
        "median_ms": round(statistics.median(samples), 3),
        "mean_ms": round(statistics.mean(samples), 3),
        "min_ms": round(min(samples), 3),
        "max_ms": round(max(samples), 3),
        "p90_ms": round(ordered[min(len(ordered) - 1, int(len(ordered) * 0.9))], 3),
    }


def read_tree(pid: int):
    """Return (sum_rss_kib, process_count) for pid and descendants."""
    seen = set()
    stack = [pid]
    rss = 0
    count = 0
    while stack:
        current = stack.pop()
        if current in seen or current <= 0:
            continue
        seen.add(current)
        try:
            status = Path(f"/proc/{current}/status").read_text()
            for line in status.splitlines():
                if line.startswith("VmRSS:"):
                    rss += int(line.split()[1])
                    break
            count += 1
            task_dir = Path(f"/proc/{current}/task")
            for children_file in task_dir.glob("*/children"):
                try:
                    for token in children_file.read_text().split():
                        stack.append(int(token))
                except (OSError, ValueError):
                    pass
        except (OSError, ValueError):
            pass
    return rss, count


def run_memory(binary: Path, args: list[str], env: dict, timeout: float = 60.0):
    """Run once, sampling the process tree's resident memory every 0.2 ms.

    Linux wait4 ru_maxrss can include the Python parent's memory before exec, so
    it is deliberately not mixed into this number; only sampled VmRSS counts.
    """
    process = subprocess.Popen(
        [str(binary)] + args,
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    pid = process.pid
    started = time.perf_counter()
    peak_rss = 0
    peak_procs = 0
    status = None
    while True:
        rss, count = read_tree(pid)
        peak_rss = max(peak_rss, rss)
        peak_procs = max(peak_procs, count)
        waited = os.wait4(pid, os.WNOHANG)
        if waited[0] == pid:
            _, status, _usage = waited
            break
        if time.perf_counter() - started > timeout:
            process.kill()
            waited = os.wait4(pid, 0)
            _, status, _usage = waited
            raise TimeoutError(f"memory run timed out: {binary.name} {' '.join(args)}")
        time.sleep(0.0002)
    process.returncode = os.waitstatus_to_exitcode(status)
    if process.returncode != 0:
        raise RuntimeError(
            f"memory run failed ({process.returncode}): {binary.name} {' '.join(args)}"
        )
    return peak_rss, peak_procs


def prepare_binary(
    label: str,
    binary: Path,
    root: Path,
    config_live: Path,
    config_offline: Path,
    args: argparse.Namespace,
    evidence_path: Path | None,
):
    version_ms, version_out, _ = run_command(
        binary, ["--version"], make_env(root, None)
    )
    version = version_out.decode().strip()
    info = {
        "path": str(binary),
        "version": version,
        "bytes": binary.stat().st_size,
        "sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
    }
    page_url = f"http://127.0.0.1:{SERVER_PORT}/page"
    document_url = f"http://127.0.0.1:{SERVER_PORT}/document"
    pdf_url = f"http://127.0.0.1:{SERVER_PORT}/sample.pdf"
    multi_urls = [f"http://127.0.0.1:{SERVER_PORT}/multi/{i}" for i in range(8)]
    cold_args = [
        "-c",
        str(config_live),
        "research",
        "Historia del Imperio Romano",
        "--language",
        "es",
        "--depth",
        "standard",
        "--format",
        "json",
        "--provider",
        "simulated_search",
    ]
    reuse_live_args = (
        [
            "-c",
            str(config_live),
            "research",
            "Historia del Imperio Romano",
            "--language",
            "es",
            "--format",
            "json",
            "--evidence",
            str(evidence_path),
        ]
        if evidence_path
        else None
    )
    reuse_offline_args = (
        [
            "-c",
            str(config_offline),
            "research",
            "Historia del Imperio Romano",
            "--language",
            "es",
            "--format",
            "json",
            "--evidence",
            str(evidence_path),
        ]
        if evidence_path
        else None
    )
    # name -> (arguments, fresh cache each repetition)
    categories = {
        "startup": (["--version"], False),
        "search": (
            [
                "-c",
                str(config_live),
                "search",
                "benchmark query",
                "--provider",
                "simulated_search",
                "--json",
            ],
            False,
        ),
        "extract_html": (
            [
                "-c",
                str(config_live),
                "fetch",
                document_url,
                "--force-refresh",
                "--ignore-robots",
                "--json",
            ],
            False,
        ),
        "extract_html_8": (
            [
                "-c",
                str(config_live),
                "fetch",
                *multi_urls,
                "--force-refresh",
                "--ignore-robots",
                "--json",
            ],
            False,
        ),
        "extract_pdf": (
            [
                "-c",
                str(config_live),
                "fetch",
                pdf_url,
                "--force-refresh",
                "--ignore-robots",
                "--json",
            ],
            False,
        ),
    }
    if evidence_path is not None and label != "main":
        categories["research_cold"] = (cold_args, True)
        categories["research_reuse_live"] = (reuse_live_args, True)
        categories["research_reuse_offline"] = (reuse_offline_args, True)
    return info, categories

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--main", type=Path, help="release binary of origin/main before the change")
    parser.add_argument("--prev", type=Path, help="optional earlier 0.4.0 binary for optimization data")
    parser.add_argument("--new", type=Path, required=True, help="release binary under test")
    parser.add_argument("--out", type=Path, help="write JSON measurements here")
    parser.add_argument("--startup-reps", type=int, default=25)
    parser.add_argument("--search-reps", type=int, default=20)
    parser.add_argument("--extract-reps", type=int, default=15)
    parser.add_argument("--extract8-reps", type=int, default=10)
    parser.add_argument("--research-reps", type=int, default=7)
    parser.add_argument("--reuse-reps", type=int, default=15)
    parser.add_argument("--memory-reps", type=int, default=3)
    args = parser.parse_args()
    reps_for = {
        "startup": args.startup_reps,
        "search": args.search_reps,
        "extract_html": args.extract_reps,
        "extract_html_8": args.extract8_reps,
        "extract_pdf": args.extract_reps,
        "research_cold": args.research_reps,
        "research_reuse_live": args.reuse_reps,
        "research_reuse_offline": args.reuse_reps,
    }

    binaries = []
    if args.main:
        binaries.append(("main", args.main.resolve()))
    if args.prev:
        binaries.append(("prev", args.prev.resolve()))
    binaries.append(("new", args.new.resolve()))
    for label, path in binaries:
        if not path.is_file():
            parser.error(f"{label} binary not found: {path}")
    labels_order = [label for label, _ in binaries]

    work = Path(tempfile.mkdtemp(prefix="pirgano-bench-"))
    try:
        server_root = work / "server"
        server_root.mkdir(parents=True)
        with LocalServer():
            config_live = write_config(server_root / "config-live.toml", offline=False)
            config_offline = write_config(server_root / "config-offline.toml", offline=True)
            evidence_path = work / "enriched.evidence.json"
            evidence_run = [
                "-c",
                str(config_live),
                "research",
                "Historia del Imperio Romano",
                "--language",
                "es",
                "--depth",
                "standard",
                "--format",
                "json",
                "--provider",
                "simulated_search",
                "--save-evidence",
                str(evidence_path),
            ]
            evidence_cache = work / "cache" / "evidence-generation"
            shutil.rmtree(evidence_cache, ignore_errors=True)
            reset_counts()
            evidence_ms, evidence_out, _ = run_command(
                args.new.resolve(),
                evidence_run,
                make_env(work, evidence_cache),
            )
            evidence_requests = snapshot_counts()
            evidence_report = json.loads(evidence_out)
            assert evidence_report["schema"] == "pirgano.research/v1"
            assert evidence_report["abstained"] is False
            assert evidence_path.is_file()

            infos = {}
            specs = {}
            for label, path in binaries:
                infos[label], specs[label] = prepare_binary(
                    label,
                    path,
                    work,
                    config_live,
                    config_offline,
                    args,
                    evidence_path,
                )
            category_names = []
            for label in labels_order:
                for name in specs[label]:
                    if name not in category_names:
                        category_names.append(name)

            measurements = {label: {} for label in labels_order}
            for name in category_names:
                active = [label for label in labels_order if name in specs[label]]
                reps = reps_for[name]
                # Warmup every binary once before timing this category.
                for label in active:
                    cmd, _fresh = specs[label][name]
                    warm_cache = work / "cache-warm" / label / name
                    shutil.rmtree(warm_cache, ignore_errors=True)
                    run_command(binary_for(label, binaries), cmd, make_env(work, warm_cache))
                samples = {label: [] for label in active}
                request_sets = {label: [] for label in active}
                outputs = {label: [] for label in active}
                for rep in range(reps):
                    shift = rep % len(active)
                    order = active[shift:] + active[:shift]
                    for label in order:
                        cmd, fresh_cache = specs[label][name]
                        cache = work / "cache" / label / name / str(rep)
                        shutil.rmtree(cache, ignore_errors=True)
                        env = make_env(work, cache)
                        reset_counts()
                        before = snapshot_counts()
                        ms, out, _ = run_command(binary_for(label, binaries), cmd, env)
                        after = snapshot_counts()
                        samples[label].append(ms)
                        request_sets[label].append(request_delta(before, after))
                        if name.startswith("research_"):
                            report = json.loads(out)
                            assert report.get("schema") == "pirgano.research/v1", report
                            assert report.get("abstained") is False, report
                            outputs[label].append(report.get("data"))
                memory_peaks = {label: [] for label in active}
                process_peaks = {label: [] for label in active}
                for mrep in range(args.memory_reps):
                    shift = mrep % len(active)
                    order = active[shift:] + active[:shift]
                    for label in order:
                        cmd, _fresh = specs[label][name]
                        cache = work / "cache-mem" / label / name / str(mrep)
                        shutil.rmtree(cache, ignore_errors=True)
                        env = make_env(work, cache)
                        rss, procs = run_memory(
                            binary_for(label, binaries), cmd, env
                        )
                        memory_peaks[label].append(rss)
                        process_peaks[label].append(procs)
                for label in active:
                    reqs = request_sets[label]
                    first_requests = reqs[0] if reqs else {}
                    consistent = all(req == first_requests for req in reqs)
                    if outputs[label] and any(v != outputs[label][0] for v in outputs[label]):
                        raise RuntimeError(f"non-deterministic research output in {label}/{name}")
                    measurements[label][name] = {
                        "latency": latency_stats(samples[label]),
                        "samples_ms": [round(v, 3) for v in samples[label]],
                        "requests_per_run": (
                            first_requests if consistent else {"inconsistent": reqs}
                        ),
                        "memory_rss_kib_max": max(memory_peaks[label]),
                        "process_tree_peak_count": max(process_peaks[label]),
                    }

            report = {
                "method": {
                    "server": (
                        "loopback simulated search provider `simulated_search` (HTTP plugin) "
                        "and simulated OpenAI-compatible model `simulated-cauce`"
                    ),
                    "fresh_cache_each_run": True,
                    "binaries_interleaved_per_repetition": True,
                    "latency": "wall time of subprocess.run around the whole executable",
                    "memory": (
                        "maximum sampled sum of VmRSS over the process and its child "
                        "processes (0.2 ms polling); peak process count sampled"
                    ),
                    "repetitions": {
                        "startup": args.startup_reps,
                        "search": args.search_reps,
                        "extract": args.extract_reps,
                        "extract8": args.extract8_reps,
                        "research_cold": args.research_reps,
                        "research_reuse": args.reuse_reps,
                        "memory": args.memory_reps,
                    },
                },
                "evidence_generation": {
                    "latency_ms": round(evidence_ms, 3),
                    "requests": evidence_requests,
                    "bytes": evidence_path.stat().st_size,
                },
                "binaries": infos,
                "measurements": measurements,
            }
            for label in labels_order:
                info = infos[label]
                startup = measurements[label].get("startup", {}).get("latency", {})
                print(
                    f"{label}: {info['version']} {info['bytes']} bytes "
                    f"sha256={info['sha256'][:12]} "
                    f"startup={startup.get('median_ms')}ms",
                    file=sys.stderr,
                )
            text = json.dumps(report, ensure_ascii=False, indent=2)
            if args.out:
                args.out.parent.mkdir(parents=True, exist_ok=True)
                args.out.write_text(text + "\n")
            else:
                print(text)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def binary_for(label: str, binaries):
    for name, path in binaries:
        if name == label:
            return path
    raise KeyError(label)

if __name__ == "__main__":
    main()
