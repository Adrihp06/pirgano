"""Offline tests for scripts/bench_documents.py. Standard library only.

Run: python3 -B scripts/bench_documents_test.py
The optional integration test uses the existing Pirgano binary and never builds.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import bench_documents as bench
import bench_documents_fixtures as fixtures_mod
import bench_documents_worker as worker


class FixtureTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixtures = fixtures_mod.load_fixtures()

    def test_reference_matches_recipe(self):
        for doc in self.fixtures.docs.values():
            self.assertGreater(len(doc.body_text), 1000)
            self.assertTrue(doc.title)
            self.assertEqual(fixtures_mod.extract_fields(f"{doc.title} {doc.body_text}"),
                             doc.fields)

    def test_listing_titles_match_notices(self):
        for listing in self.fixtures.listings:
            page = (self.fixtures.root / listing.file).read_text(errors="replace")
            for doc_id in listing.documents:
                doc = self.fixtures.docs[doc_id]
                self.assertEqual(fixtures_mod.listing_title(page, doc.pdf), doc.title)

    def test_scenarios_cover_documents(self):
        names = {scenario.name for scenario in self.fixtures.scenarios}
        self.assertIn("list-2026-09-29", names)
        self.assertIn("pdf-35459", names)
        self.assertEqual(len(self.fixtures.docs), 5)
        self.assertEqual(len(self.fixtures.scenarios), 7)

    def test_body_text_ignores_void_tags(self):
        page = ('<div id="textoxslt"><p>uno<br>dos</p><img src="x">'
                '<div>tres</div></div><p>fuera</p>')
        self.assertEqual(fixtures_mod.body_text(page), "uno dos tres")

    def test_missing_fixture_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(fixtures_mod.FixtureError):
                fixtures_mod.load_fixtures(Path(directory))


class ServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixtures = fixtures_mod.load_fixtures()
        cls.server = bench.FixtureServer(cls.fixtures)
        cls.server.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.stop()

    def get(self, path):
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        return opener.open(self.server.base + path, timeout=5).read()

    def test_robots(self):
        self.assertIn(b"Allow: /", self.get("/robots.txt"))

    def test_all_fixture_payloads(self):
        for listing in self.fixtures.listings:
            self.assertEqual(self.get(listing.url), (self.fixtures.root / listing.file).read_bytes())
        for doc in self.fixtures.docs.values():
            path = f"/boe/dias/{doc.date.replace('-', '/')}/pdfs/{doc.pdf}"
            self.assertEqual(self.get(path), (self.fixtures.root / doc.pdf).read_bytes())

    def test_unknown_path(self):
        with self.assertRaises(urllib.error.HTTPError) as caught:
            self.get("/missing")
        self.assertEqual(caught.exception.code, 404)


class ScoringTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixtures = fixtures_mod.load_fixtures()
        cls.pdf_scenario = next(item for item in cls.fixtures.scenarios
                                if item.name == "pdf-33965")
        cls.list_scenario = next(item for item in cls.fixtures.scenarios
                                 if item.name == "list-2026-09-29")

    def pdf_row(self, doc):
        return {"pdf": f"https://example.test/{doc.pdf}", **doc.fields}

    def listing_row(self, doc):
        return {"pdf": f"https://example.test/{doc.pdf}", "titulo": doc.title, **doc.fields}

    def test_pdf_scenario(self):
        doc = self.fixtures.docs["33965"]
        score = bench.score_result(self.fixtures, self.pdf_scenario,
                                   {"rows": [self.pdf_row(doc)]})
        self.assertTrue(score["complete"])
        self.assertEqual(score["fields_ok"], 3)
        self.assertEqual(score["titles_expected"], 0)

    def test_listing_scenario(self):
        rows = [self.listing_row(self.fixtures.docs[doc_id])
                for doc_id in self.list_scenario.documents]
        score = bench.score_result(self.fixtures, self.list_scenario, {"rows": rows})
        self.assertTrue(score["complete"])
        self.assertEqual(score["titles_ok"], 2)

    def test_wrong_field_and_unknown_row(self):
        doc = self.fixtures.docs["33965"]
        row = self.pdf_row(doc)
        row["plazo"] = "never"
        score = bench.score_result(self.fixtures, self.pdf_scenario,
                                   {"rows": [row, self.pdf_row(self.fixtures.docs["31534"])]})
        self.assertFalse(score["complete"])
        self.assertEqual(score["fields_ok"], 2)
        self.assertEqual(score["unknown_rows"], 1)

    def test_coverage(self):
        doc = self.fixtures.docs["33965"]
        row = self.pdf_row(doc)
        row["_pdf_text"] = doc.body_text
        result = bench.coverage({"rows": [row]}, self.fixtures, self.pdf_scenario)
        self.assertEqual(result["coverage"], 1.0)
        self.assertEqual(result["texts_found"], 1)
        empty = bench.coverage({"rows": [self.pdf_row(doc)]}, self.fixtures,
                               self.pdf_scenario)
        self.assertEqual(empty["coverage_num"], 0)
        self.assertEqual(empty["texts_found"], 0)

    def test_row_key(self):
        self.assertEqual(bench.row_key({"pdf": "http://x/BOE-B-2026-31534.pdf"}), "31534")
        self.assertIsNone(bench.row_key({"pdf": "http://x/none.pdf"}))

    def test_payload_metrics(self):
        payload = {"rows": [{"a": 1}]}
        text = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        metrics = bench.payload_metrics(payload)
        self.assertEqual(metrics["payload_chars"], len(text))
        self.assertEqual(metrics["payload_bytes"], len(text.encode()))
        self.assertEqual(metrics["tokens_est"], len(text) // 4)

    def test_stats(self):
        result = bench.stats([3, 1, 2, 4])
        self.assertEqual(result["median"], 2.5)
        self.assertEqual(result["min"], 1)
        self.assertEqual(result["max"], 4)
        self.assertEqual(bench.stats([]), None)
        self.assertEqual(bench.format_kib(1024), "1.0 MiB")


class ProcessTests(unittest.TestCase):
    def test_cold_runner(self):
        result = bench.run_cold([sys.executable, "-B", "-c", "print('ok')"],
                                {"PATH": os.environ.get("PATH", "")}, 10)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), "ok")
        self.assertFalse(result.timed_out)
        self.assertGreaterEqual(result.cpu_s, 0)
        self.assertGreater(result.seconds, 0)

    def test_sampler(self):
        process = subprocess.Popen([sys.executable, "-B", "-c",
                                    "import time; time.sleep(.3)"],
                                   start_new_session=True)
        sampler = bench.Sampler(process.pid, 0.01)
        sampler.start()
        time.sleep(0.15)
        baseline = bench.tree_pss_kib(process.pid)
        cpu = bench.tree_cpu_s(process.pid)
        sampler.stop()
        process.wait(timeout=5)
        self.assertIsNotNone(baseline)
        self.assertGreater(baseline, 0)
        self.assertIsNotNone(cpu)
        self.assertGreaterEqual(cpu, 0)
        self.assertIsNotNone(sampler.peak())
        self.assertGreater(sampler.peak(), 0)

    def test_allocated_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "file"
            path.write_bytes(b"x" * 4096)
            self.assertGreater(bench.allocated_bytes(path), 0)
            self.assertGreater(bench.allocated_bytes(Path(directory)), 0)


class WorkerTests(unittest.TestCase):
    def test_pdf_detection(self):
        self.assertTrue(worker.is_pdf("http://x/BOE-B-2026-31534.pdf"))
        self.assertTrue(worker.is_pdf("http://x/a.PDF"))
        self.assertFalse(worker.is_pdf("http://x/list/"))

    def test_versions(self):
        versions = worker.package_versions("python")
        self.assertIn("python", versions)


BINARY = Path(os.environ.get("PIRGANO_BIN", HERE.parent / "target/release/pirgano"))


@unittest.skipUnless(BINARY.is_file(),
                     "existing release binary not found")
class PirganoIntegrationTests(unittest.TestCase):
    def test_cold_listing(self):
        binary = BINARY.resolve()
        fixtures = fixtures_mod.load_fixtures()
        scenario = next(item for item in fixtures.scenarios
                        if item.name == "list-2026-09-29")
        server = bench.FixtureServer(fixtures)
        server.start()
        self.addCleanup(server.stop)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / "config.toml"
            config.write_text("[general]\nkeyless=true\n[fetch]\n"
                              "allow_private_ips=true\nper_domain_rps=1000\n")
            env = {"HOME": str(root), "PATH": os.environ.get("PATH", ""),
                   "PIRGANO_KEYLESS": "1", "PYTHONDONTWRITEBYTECODE": "1"}
            cold = bench.run_cold([str(binary), "-c", str(config), "scrape",
                                   scenario.url(server.base), "--recipe",
                                   str(fixtures_mod.RECIPE_PATH)], env, 30)
            self.assertEqual(cold.returncode, 0, cold.stderr)
            result = json.loads(cold.stdout)
            score = bench.score_result(fixtures, scenario, result)
            self.assertTrue(score["complete"], score)
            self.assertGreater(cold.seconds, 0)
            self.assertGreaterEqual(cold.cpu_s, 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
