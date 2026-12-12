#!/usr/bin/env python3
"""Compare place page discovery on a fixed JSONL sample over keyless MCP.

Run once per binary. With --report, rescore an existing output file offline.
Requires the same input fields as bench_places_speed.py, plus category.
"""
import argparse
import json
from pathlib import Path
import tempfile
import time
import unicodedata
from urllib.parse import urlsplit

import bench_agents as agents
from bench_places_speed import search_query


def normalize(text):
    # Remove Latin accents without dropping Japanese voicing marks.
    text = unicodedata.normalize("NFKC", text).casefold()
    return "".join(
        c for ch in text
        for c in (unicodedata.normalize("NFD", ch) if "LATIN" in unicodedata.name(ch, "") else ch)
        if c.isalnum()
    )


def page(hit):
    host = urlsplit(hit["url"]).hostname or ""
    return not any(host == h or host.endswith("." + h) for h in
                   ("wikimedia.org", "wikidata.org", "openstreetmap.org"))


def matches(place, hit):
    names = [place["name"], place.get("english_name"), *(place.get("all_names") or [])]
    texts = [normalize(hit["title"]), normalize(hit["snippet"])]
    return any(alias and any(alias in text for text in texts)
               for name in names if name and (alias := normalize(name)))


def metrics(place, hits):
    named = [matches(place, h) for h in hits[:3]]
    pages = [match and page(h) for match, h in zip(named, hits)]
    return dict(name_at_3=any(named), page_at_3=any(pages), page_first=any(pages[:1]),
                empty=not hits)


def run(args, places):
    with tempfile.TemporaryDirectory() as tmp, args.out.open("x") as f:
        engine = agents.make_engines(args, Path(tmp))[0]
        try:
            for place in places:
                query = search_query(place)
                start = time.monotonic()
                if args.engines == "free-search":
                    hits, raw = engine.search(query, 8)
                else:
                    params = dict(query=query, category="places", max_results=8,
                                  lat=place["latitude"], lon=place["longitude"])
                    if args.batch:
                        params["batch"] = True
                    if args.typed:
                        params["place_type"] = place["category"]
                    raw = engine.mcp.call("web_search", params)
                    hits = json.loads(raw)["results"]
                print(json.dumps([query, hits, raw], ensure_ascii=False), file=f, flush=True)
                time.sleep(max(.1, args.interval - (time.monotonic() - start)))
        finally:
            engine.mcp.close()


def report(places, path):
    with path.open() as f:
        rows = list(map(json.loads, f))
    scores = []
    for place, (query, hits, _) in zip(places, rows, strict=True):
        if query != search_query(place):
            raise ValueError(f"Different sample order at {query}")
        scores.append(metrics(place, hits))
    return {"n": len(scores), **{k: sum(s[k] for s in scores) for k in scores[0]}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sample", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--report", action="store_true")
    parser.add_argument("--engines", choices=["pirgano", "free-search"], default="pirgano")
    parser.add_argument("--bin", default="target/release/pirgano")
    parser.add_argument("--web-engines", action="store_true")
    parser.add_argument("--batch", action="store_true", help="use Pirgano’s built-in place scheduler")
    parser.add_argument("--typed", action="store_true")
    parser.add_argument("--free-search", default="uvx free-search-mcp@1.0.1")
    parser.add_argument("--timeout", type=float, default=18)
    parser.add_argument("--interval", type=float, default=1.55)
    args = parser.parse_args()
    with args.sample.open() as f:
        places = list(map(json.loads, f))
    if not places:
        parser.error("Empty sample")
    if not args.report:
        run(args, places)
    print(json.dumps(report(places, args.out)))
