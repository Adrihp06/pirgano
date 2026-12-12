#!/usr/bin/env python3
"""Offline tests of scripts/bench_agents.py: python3 scripts/bench_agents_test.py"""

import datetime as dt
import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_agents as b  # noqa: E402

FREE = """# q — 2 results
## 1. Python releases
<https://endoflife.date/python>
_endoflife · record · dated 2026-12-08 · score 0.08_
> Latest release 3.15.3

## 2. Other
<https://example.com/x>
_duckduckgo · score 0.01_
> nothing

notes: ignore me
"""


class Fake:
    name, search_only = "fake", False

    def search(self, query, k):
        return [b.hit("a", "https://a.org", "no"), b.hit("b", "https://b.org", "no")], "x" * 40

    def fetch(self, url, query, tokens):
        if "a.org" in url:
            raise b.ToolError("blocked")
        return "the answer is 6379 in redis", "y" * 80


class Tests(unittest.TestCase):
    def test_languages(self):
        qs, _ = b.suite(True)
        self.assertEqual(len({q["id"] for q in qs}), 60)
        for lang in ("en", "es", "it", "fr", "de", "pt"):
            self.assertEqual(sum(q["lang"] == lang for q in qs), 10)
        for q in qs:
            self.assertLess(b.coverage(q["evidence"], q["query"]), 1, q["id"])

    def test_isolated_servers(self):
        import tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        for web in (True, False):
            with tempfile.TemporaryDirectory() as tmp, patch.dict(b.os.environ, {"OURRS_API_KEY": "test"}):
                args = SimpleNamespace(engines="pirgano,free-search", bin="pirgano",
                                       free_search="free-search", timeout=10, web_engines=web)
                for engine in b.make_engines(args, Path(tmp)):
                    env = engine.mcp.env
                    self.assertNotIn("OURRS_API_KEY", env)
                    self.assertEqual(env["HOME"], str(Path(tmp) / "home"))
                    self.assertEqual(env["PIRGANO_KEYLESS"], "1")
                    self.assertEqual(env["PIRGANO_ENABLE_WEB_ENGINES"], str(int(web)))

    def test_query_set(self):
        qs = b.queries()
        self.assertEqual(len(qs), 200)
        self.assertEqual(len({q["query"] for q in qs}), 200)
        self.assertEqual(sum(q["lang"] == "es" for q in qs), 100)
        for q in qs:
            for group in q["evidence"]:
                re.compile(b.fold_pattern(group))
            for d in q["domains"]:
                self.assertRegex(d, r"^[a-z0-9.-]+\.[a-z]+$", q["id"])
            self.assertLess(b.coverage(q["evidence"], q["query"]), 1, f"{q['id']} passes on its own query")

    def test_coverage_ignores_case_and_accents(self):
        self.assertEqual(b.coverage(["garcia marquez", "soledad"], "Gabriel García Márquez, Soledad"), 1)
        self.assertEqual(b.coverage(["1989", "berlin"], "Berlin"), 0.5)

    def test_parsers(self):
        hits = b.parse_free_search(FREE)
        self.assertEqual([h["url"] for h in hits], ["https://endoflife.date/python", "https://example.com/x"])
        self.assertEqual(hits[0]["date"], "2026-12-08")
        self.assertNotIn("ignore", hits[1]["snippet"])
        k = b.parse_pirgano('{"results":[{"title":"t","url":"u","snippet":"s","published_at":"2026-01-02","place":{"phone":"1"}}]}')
        self.assertEqual(k[0]["snippet"], "s 1")
        self.assertEqual(k[0]["date"], "2026-01-02")
        with self.assertRaises(b.ToolError):
            b.parse_pirgano('{"error":"boom"}')

    def test_dates(self):
        today = dt.date(2026, 12, 12)
        self.assertEqual(b.newest_date("Oct. 7, 2024 and 3 March 2025, 2030-01-01", today), dt.date(2025, 3, 3))
        self.assertIsNone(b.newest_date("no date", today))

    def test_domains(self):
        self.assertTrue(b.in_domains("https://www.docs.python.org/3", ["python.org"]))
        self.assertFalse(b.in_domains("https://notpython.org", ["python.org"]))

    def test_policy_and_summary(self):
        q = next(q for q in b.queries() if q["id"] == "017-en")
        ticks = iter(range(100))
        row = b.run_query(Fake(), q, clock=lambda: next(ticks))
        self.assertEqual((row["calls"], row["time_s"], row["tokens"]), (3, 3, 30))
        self.assertEqual(row["evidence_at"]["url"], "https://b.org")
        self.assertEqual(len(row["errors"]), 1)
        other = dict(row, engine="other", evidence_at=None)
        s = b.summarize([row, other], {q["id"]: q}, "fake")
        self.assertEqual(s["engines"]["fake"]["all"]["solved"], 1)
        self.assertEqual(s["paired"]["other"]["only_baseline_solved"], 1)
        self.assertIn("| fake |", b.markdown(s, {"baseline": "fake"}))


if __name__ == "__main__":
    unittest.main()
