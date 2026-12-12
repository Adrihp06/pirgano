#!/usr/bin/env python3
"""Speed bench for `web_search` with category `places` and `near` (stdlib only).

Starts `pirgano serve` on a free localhost port with a fresh cache dir and the web engines add-on
on, sends N place searches at concurrency C, and reports wall time, latency percentiles,
per-provider status counts and, per place, the result URLs with entity_match >= 0.6 ("good").

    scripts/bench_places_speed.py --bin target/release/pirgano --out /tmp/after.json \
        [--sample sample150.jsonl] [-n 150] [-c 20] [--rate 0.8] [--locality] \
        [--compare /tmp/base.json]

Queries are built like travel-ruter's `search_query`: the place name (English name when it is
Latin), then up to two area names in the same script. `near` is the place's coordinates with
radius_km 5. `--locality` also sends `locality` (the place's address locality, else its first
area in the query's script), which lets Pirgano skip the reverse geocoding lookup.
`--compare` prints the share of the other run's good URLs still present, and the new ones.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import json
import os
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import unicodedata
import urllib.error
import urllib.request
from collections import Counter, defaultdict

DEFAULT_SAMPLE = os.path.expanduser(
    "~/.travel-ruter-evidence/place-search-bench/runs/20261204-472924c-prod-fix/sample150.jsonl"
)
GOOD = 0.6


def is_latin(text: str) -> bool:
    return all(
        not ch.isalpha() or unicodedata.name(ch, "").startswith("LATIN")
        for ch in unicodedata.normalize("NFKC", text)
    )


def search_query(p: dict) -> str:
    """travel-ruter `place_sheets.search_query`: best name + up to two areas in its script."""
    native = (p.get("name") or "").strip()
    areas = [*(p.get("official_area") or []), *(p.get("area") or [])]
    native_areas = [a for a in areas if a.strip() and not is_latin(a)]
    if native and not is_latin(native) and native_areas:
        base, latin = native, False
    else:
        english = (p.get("english_name") or "").strip()
        base = english if english and is_latin(english) else native
        latin = is_latin(base)
    if not base:
        return ""
    parts, seen = [base], {base.casefold()}
    for item in areas:
        clean = item.strip()
        if clean and is_latin(clean) == latin and clean.casefold() not in seen:
            parts.append(clean)
            seen.add(clean.casefold())
            if len(parts) >= 3:
                break
    return " ".join(parts)[:200]


def locality_of(p: dict, query: str) -> str | None:
    loc = ((p.get("address") or {}).get("locality") or "").strip()
    if loc:
        return loc
    latin = is_latin(query)
    for a in p.get("area") or []:
        if a.strip() and is_latin(a) == latin:
            return a.strip()
    return None


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def post(url: str, body: dict, timeout: float) -> dict:
    req = urllib.request.Request(
        url, data=json.dumps(body).encode(), headers={"Content-Type": "application/json"}
    )
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read())


def pct(values: list[float], q: float) -> float:
    if not values:
        return 0.0
    v = sorted(values)
    return v[min(len(v) - 1, int(round(q * (len(v) - 1))))]


def compare(cur: dict, other_path: str) -> dict:
    with open(other_path) as f:
        other = json.load(f)
    a = {k: set(v) for k, v in cur["good_urls"].items()}
    b = {k: set(v) for k, v in other["good_urls"].items()}
    common = sorted(set(a) & set(b))
    base_total = sum(len(b[k]) for k in common)
    kept = sum(len(a[k] & b[k]) for k in common)
    new = sum(len(a[k] - b[k]) for k in common)
    places_lost = [k for k in common if b[k] and not a[k]]
    places_won = [k for k in common if a[k] and not b[k]]
    return {
        "other": other_path,
        "places": len(common),
        "other_good_urls": base_total,
        "this_good_urls": sum(len(a[k]) for k in common),
        "kept": kept,
        "kept_fraction": round(kept / base_total, 3) if base_total else None,
        "new": new,
        "places_with_good_other_only": len(places_lost),
        "places_with_good_this_only": len(places_won),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", default="target/release/pirgano")
    ap.add_argument("--sample", default=DEFAULT_SAMPLE)
    ap.add_argument("-n", type=int, default=150, help="places (first N lines)")
    ap.add_argument("-c", "--concurrency", type=int, default=20)
    ap.add_argument(
        "--rate",
        type=float,
        default=0.0,
        help="start at most this many searches per second (0 = as fast as the concurrency "
        "allows). Paced providers (Bing 1/s, OURRS 100/min) then see the same load whatever "
        "the binary's speed, which makes quality comparable between runs.",
    )
    ap.add_argument("--config", help="pirgano config.toml (default: built-in defaults)")
    ap.add_argument("--locality", action="store_true", help="send `locality` with each search")
    ap.add_argument("--out", required=True, help="JSON output path")
    ap.add_argument("--compare", help="earlier output JSON to compare good URLs with")
    ap.add_argument("--keep-cache", action="store_true")
    args = ap.parse_args()

    with open(args.sample) as f:
        places = [json.loads(line) for line in f if line.strip()][: args.n]

    cache = tempfile.mkdtemp(prefix="pirgano-bench-cache-")
    port = free_port()
    env = dict(os.environ, PIRGANO_ENABLE_WEB_ENGINES="1", PIRGANO_CACHE_DIR=cache)
    if args.config:
        env["PIRGANO_CONFIG"] = args.config
    else:
        # Make sure no user config leaks in: point at an empty file.
        empty = os.path.join(cache, "empty.toml")
        open(empty, "w").close()
        env["PIRGANO_CONFIG"] = empty
    log_path = args.out + ".server.log"
    log = open(log_path, "w")
    srv = subprocess.Popen(
        [args.bin, "serve", "--bind", f"127.0.0.1:{port}"], env=env, stdout=log, stderr=log
    )
    base = f"http://127.0.0.1:{port}"
    try:
        for _ in range(100):
            try:
                urllib.request.urlopen(base + "/health", timeout=1).read()
                break
            except (urllib.error.URLError, ConnectionError):
                time.sleep(0.1)
        else:
            print("server did not start; see", log_path, file=sys.stderr)
            return 1

        def one(item: tuple[int, dict]) -> dict:
            i, p = item
            if args.rate > 0:
                wait = t_start + i / args.rate - time.monotonic()
                if wait > 0:
                    time.sleep(wait)
            q = search_query(p)
            body = {
                "queries": [q],
                "category": "places",
                "near": {"lat": p["latitude"], "lon": p["longitude"], "radius_km": 5},
                "max_results": 10,
            }
            if args.locality and (loc := locality_of(p, q)):
                body["locality"] = loc
            t0 = time.monotonic()
            try:
                resp = post(base + "/v1/search", body, timeout=60)
                err = None
            except Exception as e:  # noqa: BLE001 - report any failure as a row
                resp, err = {}, repr(e)
            ms = (time.monotonic() - t0) * 1000
            good = [h["url"] for h in resp.get("results", []) if h.get("entity_match", 0) >= GOOD]
            return {
                "qid": p["qid"],
                "query": q,
                "locality": body.get("locality"),
                "latency_ms": round(ms, 1),
                "server_latency_ms": resp.get("latency_ms"),
                "error": err,
                "good_urls": good,
                "good_sources": {
                    h["url"]: h.get("sources", [])
                    for h in resp.get("results", [])
                    if h.get("entity_match", 0) >= GOOD
                },
                "provider_stats": resp.get("provider_stats", []),
            }

        t_start = time.monotonic()
        with cf.ThreadPoolExecutor(max_workers=args.concurrency) as ex:
            rows = list(ex.map(one, enumerate(places)))
        wall = time.monotonic() - t_start
    finally:
        srv.terminate()
        try:
            srv.wait(timeout=5)
        except subprocess.TimeoutExpired:
            srv.kill()
        log.close()
        if not args.keep_cache:
            shutil.rmtree(cache, ignore_errors=True)

    lat = [r["latency_ms"] for r in rows if not r["error"]]
    status: dict[str, Counter] = defaultdict(Counter)
    plat: dict[str, list[int]] = defaultdict(list)
    for r in rows:
        for s in r["provider_stats"]:
            status[s["provider"]][s["status"]] += 1
            if s["status"] == "ok":
                plat[s["provider"]].append(s["latency_ms"])
    summary = {
        "bin": os.path.abspath(args.bin),
        "n": len(rows),
        "concurrency": args.concurrency,
        "locality": args.locality,
        "rate": args.rate,
        "errors": sum(1 for r in rows if r["error"]),
        "wall_s": round(wall, 2),
        "p50_ms": round(pct(lat, 0.5)),
        "p90_ms": round(pct(lat, 0.9)),
        "max_ms": round(max(lat) if lat else 0),
        "mean_ms": round(statistics.mean(lat)) if lat else 0,
        "places_with_good": sum(1 for r in rows if r["good_urls"]),
        "good_urls_total": sum(len(r["good_urls"]) for r in rows),
        "good_only_from": dict(
            Counter(
                src[0].split(":")[0]
                for r in rows
                for src in r["good_sources"].values()
                if len({x.split(":")[0] for x in src}) == 1
            )
        ),
        "places_good_only_from": dict(
            Counter(
                next(iter({x.split(":")[0] for v in r["good_sources"].values() for x in v}))
                for r in rows
                if len({x.split(":")[0] for v in r["good_sources"].values() for x in v}) == 1
            )
        ),
        "providers": {
            p: {
                "status": dict(c),
                "ok_p50_ms": round(pct(plat[p], 0.5)),
                "ok_p90_ms": round(pct(plat[p], 0.9)),
            }
            for p, c in sorted(status.items())
        },
    }
    out = {"summary": summary, "good_urls": {r["qid"]: r["good_urls"] for r in rows}, "rows": rows}
    if args.compare:
        out["compare"] = compare(out, args.compare)
    with open(args.out, "w") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    s = summary
    print(
        f"{s['n']} searches, c={s['concurrency']}, rate={s['rate'] or 'max'}, "
        f"locality={s['locality']}, errors={s['errors']}"
    )
    print(f"wall {s['wall_s']} s | p50 {s['p50_ms']} | p90 {s['p90_ms']} | max {s['max_ms']} ms")
    print(f"places with a good URL: {s['places_with_good']} | good URLs: {s['good_urls_total']}")
    print(f"good URLs found by one provider only: {s['good_only_from']}")
    print(f"places whose good URLs all come from one provider: {s['places_good_only_from']}")
    for p, d in s["providers"].items():
        st = " ".join(f"{k}={v}" for k, v in sorted(d["status"].items()))
        print(f"  {p:14} {st:48} ok p50/p90 {d['ok_p50_ms']}/{d['ok_p90_ms']} ms")
    if "compare" in out:
        c = out["compare"]
        print(
            f"vs {c['other']}: kept {c['kept']}/{c['other_good_urls']} ({c['kept_fraction']}), "
            f"new {c['new']}, places good only there {c['places_with_good_other_only']}, "
            f"only here {c['places_with_good_this_only']}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
