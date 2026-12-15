"""Small live domain-search check. Uses one MCP process to share engine cooldowns.

Run with --live. Reports scope, attribution and topical evidence separately
from availability. Token matches are a diagnostic, not precision labels.
"""
import argparse
import json
import os
import re
import time
import unicodedata
from urllib.parse import unquote, urlsplit

from bench_agents import Mcp, ToolError

# Each expression must match the same result. Include the destination, not
# just the generic trip-planning terms, in cases with a geographic qualifier.
CASES = [
    ("people", "youtube.com", "viajes por libre", "es", (r"viaj", r"libre")),
    ("discussions", "reddit.com", "trip planning app itinerary", "en", (r"trip|travel|itiner", r"app|tool")),
    ("pages", "losviajeros.com", "planificar un viaje por libre a japon", "es", (r"japon", r"libre|viaj")),
    ("people", "travel.stackexchange.com", "travel planning", "en", (r"travel|trip", r"plan")),
    ("discussions", "travel.stackexchange.com", "Japan trip planner", "en", (r"japan", r"trip|plan")),
    ("people", "github.com", "@rust-lang", "en", (r"rust-lang",)),
    ("discussions", "reddit.com", "app organizar viajes itinerario", "es", (r"viaj|itiner", r"app|aplicacion")),
]


def evaluate(case, hit):
    provider, domain, query, _, patterns = case
    url = urlsplit(hit["url"])
    host = url.hostname or ""
    if not (host == domain or host.endswith("." + domain)):
        raise ValueError(f"{provider} leaked a result outside {domain}")
    if not any(s.startswith(provider + ":") for s in hit.get("sources", [])):
        raise ValueError(f"Missing index attribution for {provider} on {domain}")
    if query.startswith("@"):
        return url.path.strip("/").lstrip("@").casefold() == query[1:].casefold()
    # Do not let a keyword in the requested hostname count as evidence.
    text = " ".join((unquote(url.path), hit["title"], hit["snippet"])).casefold()
    text = "".join(c for c in unicodedata.normalize("NFD", text) if not unicodedata.combining(c))
    return all(re.search(pattern, text) for pattern in patterns)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", required=True, help="Query public web indexes")
    parser.add_argument("--bin", default=os.environ.get("PIRGANO_BIN", "target/debug/pirgano"))
    args = parser.parse_args()
    client = Mcp([args.bin, "--profile", "web", "mcp"], os.environ.copy(), 20)
    nonempty = topical = 0
    try:
        for i, case in enumerate(CASES):
            if i:
                time.sleep(3.1)
            provider, domain, query, lang, _ = case
            start = time.monotonic()
            try:
                reply = json.loads(client.call("web_search", {
                    "query": query, "providers": [provider], "allow_domains": [domain],
                    "lang": lang, "max_results": 4, "time_budget_ms": 6800,
                }))
            except ToolError as error:
                print(provider, domain, query, str(error), flush=True)
                continue
            hits = reply["results"]
            matched = sum(evaluate(case, h) for h in hits)
            nonempty += bool(hits)
            topical += bool(matched)
            sources = sorted({s for hit in hits for s in hit["sources"]})
            print(json.dumps({
                "provider": provider, "domain": domain, "query": query, "hits": len(hits),
                "topic_matches": matched, "ms": round(1000 * (time.monotonic() - start)),
                "sources": sources, "warnings": reply.get("warnings", []) if not hits else [],
            }, ensure_ascii=False), flush=True)
    finally:
        client.close()
    print(f"{nonempty}/{len(CASES)} nonempty, {topical}/{len(CASES)} with topical evidence")


if __name__ == "__main__":
    main()
