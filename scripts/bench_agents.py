#!/usr/bin/env python3
"""Agent benchmark: how fast and how well does a search tool give an agent useful evidence?

Drives `krill mcp` (light) and `free-search-mcp` over MCP stdio, plus optional Tavily and Brave
HTTP adapters, with the same fixed policy. Stdlib only. Method and limits: docs/BENCHMARK.md.

    scripts/bench_agents.py --bin target/release/krill                  # 200 queries, both MCPs
    scripts/bench_agents.py --engines krill,free-search,tavily,brave    # keys from the environment
    scripts/bench_agents.py --smoke                                     # 2 queries, sanity check
    scripts/bench_agents.py --report RUN_DIR                            # re-score a finished run
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import queue
import random
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_agents_queries import queries, set_hash  # noqa: E402

TOP_K = 8
FETCHES = 3
FETCH_TOKENS = 3000
LOW_QUALITY = ("pinterest.com", "quora.com", "answers.com", "scribd.com", "tiktok.com", "facebook.com")


class ToolError(Exception):
    pass


class RpcError(ToolError):
    """The server replied with an error but the transport is still usable."""


# ---------------------------------------------------------------- scoring (pure functions)

def fold(text: str) -> str:
    return "".join(c for c in unicodedata.normalize("NFKD", text) if not unicodedata.combining(c)).casefold()


def coverage(evidence: list[str], text: str) -> float:
    """Share of the evidence groups that match."""
    t = fold(text)
    # NFKD turns "º" into "o", so the patterns are folded the same way (regex escapes are ASCII).
    return sum(bool(re.search(fold_pattern(g), t)) for g in evidence) / len(evidence)


def fold_pattern(pattern: str) -> str:
    return "".join(c for c in unicodedata.normalize("NFKD", pattern) if not unicodedata.combining(c)).lower()


def domain_of(url: str) -> str:
    return (urllib.parse.urlsplit(url).hostname or "").lower().removeprefix("www.")


def in_domains(url: str, domains) -> bool:
    d = domain_of(url)
    return any(d == x or d.endswith("." + x) for x in domains)


MONTHS = {m: i for i, m in enumerate("jan feb mar apr may jun jul aug sep oct nov dec".split(), 1)}


def newest_date(text: str, today: dt.date) -> dt.date | None:
    """Newest plausible date written in a result (URL, title, snippet or engine date field)."""
    found = []
    for y, m, d in re.findall(r"\b(20[0-3]\d)[-/](\d\d)[-/](\d\d)", text):
        found.append((int(y), int(m), int(d)))
    mon = r"(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?"
    for m, d, y in re.findall(rf"\b{mon} (\d{{1,2}}),? (20[0-3]\d)", text, re.I):
        found.append((int(y), MONTHS[m.lower()], int(d)))
    for d, m, y in re.findall(rf"\b(\d{{1,2}}) {mon} (20[0-3]\d)", text, re.I):
        found.append((int(y), MONTHS[m.lower()], int(d)))
    dates = []
    for y, m, d in found:
        try:
            date = dt.date(y, m, d)
        except ValueError:
            continue
        if date <= today:
            dates.append(date)
    return max(dates, default=None)


def score_row(q: dict, row: dict) -> dict:
    """Everything that can be derived from the stored trace, so a run can be re-scored."""
    today = dt.date.fromisoformat(row["date"])
    top = row["results"][:3]
    texts = [f"{r['title']}\n{r['snippet']}" for r in top]
    relevant = [coverage(q["evidence"], t) >= 0.5 or in_domains(r["url"], q["domains"]) for r, t in zip(top, texts)]
    dates = [newest_date(f"{r.get('date') or ''} {r['url']} {t}", today) for r, t in zip(top, texts)]
    ev = row.get("evidence_at")
    solved_snip = any(coverage(q["evidence"], f"{r['title']}\n{r['snippet']}") == 1 for r in row["results"])
    return {
        "solved": float(ev is not None),
        "solved_snippets": float(solved_snip),
        "tte_s": ev["s"] if ev else None,
        "time_s": row["time_s"],
        "calls": float(row["calls"]),
        "tokens": float(row["tokens"]),
        "top3_precision": sum(relevant) / 3,
        "top3_coverage": max((coverage(q["evidence"], t) for t in texts), default=0.0),
        "authority_top3": float(any(in_domains(r["url"], q["domains"]) for r in top)) if q["domains"] else None,
        "low_quality_top3": sum(in_domains(r["url"], LOW_QUALITY) for r in top) / 3,
        "distinct_domains_top3": float(len({domain_of(r["url"]) for r in top})),
        "dated_top3": sum(d is not None for d in dates) / 3 if q["fresh"] else None,
        "fresh_365d_top3": sum(d is not None and (today - d).days <= 365 for d in dates) / 3 if q["fresh"] else None,
        "error": float(bool(row["errors"])),
        "no_results": float(not row["results"]),
    }


def pct(values, p):
    v = sorted(values)
    if not v:
        return None
    i = (len(v) - 1) * p
    lo = int(i)
    return v[lo] + (v[min(lo + 1, len(v) - 1)] - v[lo]) * (i - lo)


def mean(values):
    v = [x for x in values if x is not None]
    return sum(v) / len(v) if v else None


def bootstrap_ci(by_intent: dict, n=2000, seed=0):
    """95% CI of the mean, resampling intents (EN and ES of one intent are not independent)."""
    groups = [by_intent[k] for k in sorted(by_intent)]
    if len(groups) < 2:
        return None
    rng = random.Random(seed)
    means = []
    for _ in range(n):
        s = [x for g in rng.choices(groups, k=len(groups)) for x in g]
        means.append(sum(s) / len(s))
    return [round(pct(means, 0.025), 3), round(pct(means, 0.975), 3)]


def aggregate(scores: list[dict]) -> dict:
    out = {"n": len(scores)}
    for k in ("solved", "solved_snippets", "top3_precision", "top3_coverage", "authority_top3", "low_quality_top3",
              "distinct_domains_top3", "dated_top3", "fresh_365d_top3", "calls", "tokens", "time_s",
              "error", "no_results"):
        m = mean(s[k] for s in scores)
        out[k] = None if m is None else round(m, 3)
    tte = [s["tte_s"] for s in scores if s["tte_s"] is not None]
    for name, p in (("tte_p50_s", 0.5), ("tte_p90_s", 0.9)):
        out[name] = None if not tte else round(pct(tte, p), 2)
    return out


def summarize(rows: list[dict], qs: dict, baseline: str) -> dict:
    scored = {}
    for r in rows:
        if r["qid"] in qs:
            scored.setdefault(r["engine"], {})[r["qid"]] = score_row(qs[r["qid"]], r)
    out = {"engines": {}, "paired": {}}
    for eng, by_q in scored.items():
        d = {"all": aggregate(list(by_q.values()))}
        for field in ("lang", "cat"):
            for value in sorted({qs[i][field] for i in by_q}):
                d[f"{field}:{value}"] = aggregate([s for i, s in by_q.items() if qs[i][field] == value])
        groups = {}
        for i, s in by_q.items():
            groups.setdefault(qs[i]["intent"], []).append(s["solved"])
        d["all"]["solved_ci95"] = bootstrap_ci(groups)
        out["engines"][eng] = d
    base = scored.get(baseline, {})
    for eng, by_q in scored.items():
        common = sorted(set(by_q) & set(base))
        if eng == baseline or not common:
            continue
        diff = {}
        for i in common:
            diff.setdefault(qs[i]["intent"], []).append(base[i]["solved"] - by_q[i]["solved"])
        both = [(base[i]["tte_s"], by_q[i]["tte_s"]) for i in common
                if base[i]["tte_s"] is not None and by_q[i]["tte_s"] is not None]
        out["paired"][eng] = {
            "n": len(common),
            "only_baseline_solved": sum(base[i]["solved"] > by_q[i]["solved"] for i in common),
            "only_other_solved": sum(base[i]["solved"] < by_q[i]["solved"] for i in common),
            "solved_diff": round(mean(x for g in diff.values() for x in g), 3),
            "solved_diff_ci95": bootstrap_ci(diff),
            "both_solved": len(both),
            "median_tte_diff_s": round(pct([a - b for a, b in both], 0.5), 2) if both else None,
        }
    return out


def markdown(summary: dict, meta: dict) -> str:
    cols = [("n", "n"), ("solved", "solved"), ("solved_snippets", "snippets only"), ("tte_p50_s", "TTE p50 s"),
            ("tte_p90_s", "TTE p90 s"), ("time_s", "mean s"), ("calls", "calls"), ("tokens", "~tokens"),
            ("top3_precision", "P@3"), ("authority_top3", "authority@3"), ("fresh_365d_top3", "fresh@3"),
            ("dated_top3", "dated@3"), ("error", "errors"), ("no_results", "empty")]
    cell = lambda v: "-" if v is None else str(v)  # noqa: E731
    reads = "fetch" if meta.get("fetches") == 1 else "fetches"
    lines = [f"# Agent benchmark {meta.get('started', '')}", "",
             f"Query set {meta.get('set_hash')}, top_k {meta.get('top_k')}, up to {meta.get('fetches')} {reads} of "
             f"{meta.get('fetch_tokens')} tokens. TTE = time to useful evidence (solved queries only).", ""]
    keys = sorted({k for d in summary["engines"].values() for k in d}, key=lambda k: (k != "all", k))
    for key in keys:
        lines += [f"## {key}", "", "| engine | " + " | ".join(c[1] for c in cols) + " |",
                  "|---" * (len(cols) + 1) + "|"]
        for eng, d in summary["engines"].items():
            if key in d:
                lines.append(f"| {eng} | " + " | ".join(cell(d[key].get(c[0])) for c in cols) + " |")
        lines.append("")
    lines += ["## Uncertainty and pairs", ""]
    for eng, d in summary["engines"].items():
        lines.append(f"- {eng}: solved 95% CI {d['all'].get('solved_ci95')}; context cost of tool list "
                     f"~{meta.get('context_tokens', {}).get(eng, 'n/a')} tokens (not in ~tokens)")
    for eng, p in summary["paired"].items():
        lines.append(f"- {meta.get('baseline')} vs {eng} on {p['n']} shared queries: solved diff {p['solved_diff']} "
                     f"(CI {p['solved_diff_ci95']}), only baseline {p['only_baseline_solved']}, only {eng} "
                     f"{p['only_other_solved']}, median TTE diff {p['median_tte_diff_s']} s on {p['both_solved']}")
    lines += ["", "Solved is a regex proxy, not a judged answer. See docs/BENCHMARK.md before quoting numbers."]
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------- MCP and HTTP engines

class Mcp:
    """Minimal MCP stdio client with a per-call timeout; restarts the server after a failure."""

    def __init__(self, cmd, env, timeout):
        self.cmd, self.env, self.timeout = cmd, env, timeout
        self.p = None
        self.context_tokens = 0

    def start(self):
        self.p = subprocess.Popen(self.cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=self.env, text=True, encoding="utf-8")
        self.lines: queue.Queue = queue.Queue()

        def pump(stream, q):
            for line in stream:
                q.put(line)
            q.put(None)

        threading.Thread(target=pump, args=(self.p.stdout, self.lines), daemon=True).start()
        self.n = 0
        init = self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                       "clientInfo": {"name": "bench", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        tools = self.rpc("tools/list", {})["tools"]
        self.context_tokens = (len(json.dumps(tools)) + len(init.get("instructions") or "")) // 4

    def send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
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
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("id") == self.n:
                if "error" in d:
                    raise RpcError(str(d["error"])[:300])
                return d["result"]

    def call(self, tool, args) -> str:
        try:
            if self.p is None or self.p.poll() is not None:
                self.start()
            r = self.rpc("tools/call", {"name": tool, "arguments": args})
        except RpcError:
            raise
        except (ToolError, OSError) as e:
            self.close()
            raise ToolError(str(e)) from None
        text = "\n".join(c.get("text", "") for c in r.get("content", []))
        if r.get("isError"):
            raise ToolError(text[:300])
        return text

    def close(self):
        if self.p:
            self.p.kill()
            self.p.wait()
            self.p = None


def hit(title, url, snippet, date=None):
    return {"title": title or "", "url": url or "", "snippet": (snippet or "")[:1200], "date": date}


def parse_krill(text: str) -> list[dict]:
    d = json.loads(text)
    if d.get("error"):
        raise RpcError(str(d["error"])[:300])
    out = []
    for r in d.get("results", []):
        facts = " ".join(str(v) for v in (r.get("place") or {}).values())
        out.append(hit(r.get("title"), r.get("url"), f"{r.get('snippet', '')} {facts}".strip(), r.get("published_at")))
    return out


def parse_free_search(text: str) -> list[dict]:
    """`search` answers in Markdown: "## N. title", "<url>", "_meta_", "> snippet"."""
    out = []
    for block in re.split(r"(?m)^## \d+\. ", text)[1:]:
        block = block.split("\nnotes:")[0].split("\nnext:")[0]
        lines = block.splitlines()
        url = next((m.group(1) for x in lines if (m := re.match(r"<(https?://[^>]+)>", x.strip()))), None)
        if url:
            date = re.search(r"(?m)^_.*?(\d{4}-\d\d-\d\d)", block)
            snip = " ".join(x.lstrip("> ") for x in lines if x.startswith(">"))
            out.append(hit(lines[0], url, snip, date.group(1) if date else None))
    return out


class Krill:
    name, search_only = "krill", False

    def __init__(self, mcp):
        self.mcp = mcp

    def search(self, query, k):
        text = self.mcp.call("web_search", {"query": query, "max_results": k})
        return parse_krill(text), text

    def fetch(self, url, query, tokens):
        text = self.mcp.call("web_fetch", {"url": url, "query": query, "max_tokens": tokens})
        d = json.loads(text)
        if d.get("error") or str(d.get("content", "")).startswith("could not read"):
            raise ToolError(str(d.get("error") or d.get("content"))[:300])
        return f"{d.get('title') or ''}\n{d.get('content', '')}", text


class FreeSearch:
    name, search_only = "free-search", False

    def __init__(self, mcp):
        self.mcp = mcp

    def search(self, query, k):
        text = self.mcp.call("search", {"query": query, "limit": k})
        return parse_free_search(text), text

    def fetch(self, url, query, tokens):
        # Its fetch is only reachable through the `exec` tool.
        code = f"async () => await web.fetch({json.dumps(url)})"
        text = self.mcp.call("exec", {"code": code, "max_tokens": max(500, tokens), "timeout_s": 45})
        return text, text


def http_json(url, headers, body=None, timeout=60):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, headers={"Content-Type": "application/json", **headers})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            raw = r.read().decode("utf-8", "replace")
        return json.loads(raw), raw
    except urllib.error.HTTPError as e:
        raise ToolError(f"HTTP {e.code}") from None
    except (OSError, ValueError) as e:
        raise ToolError(type(e).__name__) from None


class Tavily:
    name, search_only = "tavily", False

    def __init__(self, key, timeout):
        self.h, self.timeout = {"Authorization": f"Bearer {key}"}, timeout

    def search(self, query, k):
        d, _ = http_json("https://api.tavily.com/search", self.h,
                         {"query": query, "max_results": k, "search_depth": "basic"}, self.timeout)
        hits = [hit(r.get("title"), r.get("url"), r.get("content"), r.get("published_date"))
                for r in d.get("results", [])]
        return hits, json.dumps(hits, ensure_ascii=False)

    def fetch(self, url, query, tokens):
        d, _ = http_json("https://api.tavily.com/extract", self.h, {"urls": [url]}, self.timeout)
        res = d.get("results") or []
        if not res:
            raise ToolError("extract returned nothing")
        text = (res[0].get("raw_content") or "")[: tokens * 4]
        return text, text


class Brave:
    """Search only: Brave has no page reader, so only its snippets can solve a query."""
    name, search_only = "brave", True

    def __init__(self, key, timeout):
        self.h, self.timeout = {"X-Subscription-Token": key, "Accept": "application/json"}, timeout

    def search(self, query, k):
        url = "https://api.search.brave.com/res/v1/web/search?" + urllib.parse.urlencode({"q": query, "count": k})
        d, _ = http_json(url, self.h, timeout=self.timeout)
        hits = [hit(r.get("title"), r.get("url"), r.get("description"), r.get("page_age"))
                for r in (d.get("web") or {}).get("results", [])]
        return hits, json.dumps(hits, ensure_ascii=False)


# ---------------------------------------------------------------- the agent policy

def run_query(engine, q: dict, top_k=TOP_K, fetches=FETCHES, fetch_tokens=FETCH_TOKENS,
              clock=time.perf_counter) -> dict:
    """Search once; if the snippets do not hold the evidence, read the top pages one by one."""
    row = {"qid": q["id"], "engine": engine.name, "date": dt.date.today().isoformat(), "calls": 0,
           "tokens": 0, "time_s": 0.0, "results": [], "fetched": [], "errors": [], "evidence_at": None}

    def call(fn, *args):
        row["calls"] += 1
        start = clock()
        try:
            value, raw = fn(*args)
            row["tokens"] += len(raw) // 4
            return value
        except (ToolError, ValueError) as e:
            row["errors"].append(f"{fn.__name__}: {str(e)[:200]}")
            return None
        finally:
            row["time_s"] = round(row["time_s"] + clock() - start, 3)

    def found(via, url):
        row["evidence_at"] = {"via": via, "url": url, "s": row["time_s"], "calls": row["calls"],
                              "tokens": row["tokens"]}

    row["results"] = call(engine.search, q["query"], top_k) or []
    for r in row["results"]:
        if coverage(q["evidence"], f"{r['title']}\n{r['snippet']}") == 1:
            found("snippet", r["url"])
            return row
    if not engine.search_only:
        for r in row["results"][:fetches]:
            text = call(engine.fetch, r["url"], q["query"], fetch_tokens)
            if text is None:
                continue
            row["fetched"].append({"url": r["url"], "text": text[: fetch_tokens * 6]})
            if coverage(q["evidence"], text) == 1:
                found("fetch", r["url"])
                break
    return row


def make_engines(args, tmp: Path) -> list:
    # Keep comparison API keys out of both MCP server environments.
    secret = re.compile(r"TAVILY|BRAVE")
    env = {k: v for k, v in os.environ.items() if not secret.search(k)}
    if not args.shared_cache:
        env["KRILL_CACHE_DIR"] = str(tmp / "krill-cache")
        env["SEARCH_MCP_CACHE_DIR"] = str(tmp / "fs-cache")
    out = []
    for name in args.engines.split(","):
        if name == "krill":
            out.append(Krill(Mcp([args.bin, "mcp"], env, args.timeout)))
        elif name == "free-search":
            out.append(FreeSearch(Mcp(shlex.split(args.free_search), env, args.timeout)))
        elif name in ("tavily", "brave"):
            key = os.environ.get(f"{name.upper()}_API_KEY")
            if not key:
                print(f"skip {name}: {name.upper()}_API_KEY is not set", file=sys.stderr)
                continue
            out.append((Tavily if name == "tavily" else Brave)(key, args.timeout))
        else:
            sys.exit(f"unknown engine {name!r}")
    if not out:
        sys.exit("No engines available. Select krill/free-search or provide the requested API key.")
    return out


def select(qs, args):
    if args.smoke:
        return [q for q in qs if q["id"] in ("006-en", "029-es")]
    if args.lang:
        qs = [q for q in qs if q["lang"] == args.lang]
    if args.limit:
        # Seeded sample of intents, so both languages of each stay together.
        ids = sorted({q["intent"] for q in qs})
        random.Random(args.seed).shuffle(ids)
        keep = set(ids[: max(1, args.limit // (1 if args.lang else 2))])
        qs = [q for q in qs if q["intent"] in keep]
    return qs


def load_rows(path: Path) -> list[dict]:
    rows = []
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                rows.append(json.loads(line))
            except ValueError:
                pass  # a line cut by an interrupted run
    return rows


def write_report(run: Path):
    meta = json.loads((run / "meta.json").read_text())
    if meta.get("set_hash") != set_hash():
        print("warning: the query set changed since this run", file=sys.stderr)
    summary = summarize(load_rows(run / "rows.jsonl"), {q["id"]: q for q in queries()}, meta.get("baseline", "krill"))
    (run / "summary.json").write_text(json.dumps(summary, indent=1))
    text = markdown(summary, meta)
    (run / "summary.md").write_text(text)
    print(text.split("## cat:")[0])
    print(f"full report: {run / 'summary.md'}")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--engines", default="krill,free-search", help="krill,free-search,tavily,brave")
    ap.add_argument("--bin", default=shutil.which("krill") or "target/release/krill")
    ap.add_argument("--free-search", default="uvx free-search-mcp@1.0.1", help="command of the free-search server")
    ap.add_argument("--out", type=Path, help="run directory (default bench-runs/<time> under the system temp dir)")
    ap.add_argument("--resume", action="store_true", help="skip pairs already in --out")
    ap.add_argument("--report", type=Path, help="only re-score this run directory")
    ap.add_argument("--smoke", action="store_true", help="2 queries")
    ap.add_argument("--limit", type=int, help="seeded sample of about this many queries")
    ap.add_argument("--lang", choices=["en", "es"])
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--top-k", type=int, default=TOP_K)
    ap.add_argument("--fetches", type=int, default=FETCHES)
    ap.add_argument("--fetch-tokens", type=int, default=FETCH_TOKENS)
    ap.add_argument("--timeout", type=float, default=60, help="seconds per tool call")
    ap.add_argument("--pause", type=float, default=2.0, help="seconds between queries (rate limits)")
    ap.add_argument("--shared-cache", action="store_true", help="use the normal caches (warm), not empty ones")
    args = ap.parse_args(argv)
    if args.report:
        write_report(args.report)
        return 0

    if args.top_k < 1 or args.fetches < 0 or args.timeout <= 0 or args.pause < 0 or args.fetch_tokens < 1:
        ap.error("invalid result count, fetch or timing budget")
    run = args.out or Path(tempfile.gettempdir()) / "bench-runs" / time.strftime("%Y%m%d-%H%M%S")
    run.mkdir(parents=True, exist_ok=True)
    if (run / "rows.jsonl").exists() and not args.resume:
        sys.exit(f"{run} already has results: pass --resume or another --out")
    qs = select(queries(), args)
    done = {(r["engine"], r["qid"]) for r in load_rows(run / "rows.jsonl")}
    with tempfile.TemporaryDirectory(prefix="bench-agents-") as tmp:
        engines = make_engines(args, Path(tmp))
        meta = {"started": dt.datetime.now().isoformat(timespec="seconds"), "set_hash": set_hash(),
                "queries": len(qs), "engines": [e.name for e in engines], "baseline": engines[0].name,
                "top_k": args.top_k, "fetches": args.fetches, "fetch_tokens": args.fetch_tokens,
                "timeout_s": args.timeout, "pause_s": args.pause, "seed": args.seed,
                "shared_cache": args.shared_cache, "free_search": args.free_search, "context_tokens": {}}
        for name, cmd in (("krill", [args.bin, "--version"]), ("free-search", shlex.split(args.free_search) + ["--version"])):
            if name in meta["engines"]:
                meta[f"{name}_version"] = subprocess.run(cmd, capture_output=True, text=True, timeout=180).stdout.strip()
        if done:
            original = json.loads((run / "meta.json").read_text())
            for key, value in meta.items():
                if key not in ("started", "context_tokens") and value != original.get(key):
                    sys.exit(f"Changed {key} on resume. Choose a new --out directory.")
            meta["started"] = original["started"]
            # Separate a partial last line from new records after an interrupted write.
            with (run / "rows.jsonl").open("rb+") as trace:
                trace.seek(-1, 2)
                if trace.read(1) != b"\n":
                    trace.write(b"\n")
        try:
            # Start servers before timing, so downloads and cold start are not in the first query.
            for e in engines:
                if hasattr(e, "mcp"):
                    e.mcp.start()
                    meta["context_tokens"][e.name] = e.mcp.context_tokens
            (run / "meta.json").write_text(json.dumps(meta, indent=1))
            with open(run / "rows.jsonl", "a", encoding="utf-8") as out:
                rng = random.Random(args.seed)
                for i, q in enumerate(qs, 1):
                    order = rng.sample(engines, len(engines))  # no engine always goes first
                    for e in order:
                        if (e.name, q["id"]) in done:
                            continue
                        row = run_query(e, q, args.top_k, args.fetches, args.fetch_tokens)
                        out.write(json.dumps(row, ensure_ascii=False) + "\n")
                        out.flush()
                        ev = row["evidence_at"]
                        print(f"[{i}/{len(qs)}] {q['id']} {e.name:11} {'ok via ' + ev['via'] if ev else 'unsolved'} "
                              f"{row['time_s']}s calls={row['calls']}"
                              + (f" errors={len(row['errors'])}" if row["errors"] else ""), file=sys.stderr)
                    if i < len(qs):
                        if any((e.name, q["id"]) not in done for e in order):
                            time.sleep(args.pause)
        finally:
            for e in engines:
                if hasattr(e, "mcp"):
                    e.mcp.close()
    write_report(run)
    return 0


if __name__ == "__main__":
    sys.exit(main())
