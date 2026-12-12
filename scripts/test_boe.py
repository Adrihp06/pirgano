"""Regression check for the BOE recipe. No network beyond loopback."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import tomllib
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from bench_documents_fixtures import RECIPE_PATH, load_fixtures


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        data = self.server.pages.get(self.path)
        if data is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class TenderRecipe(unittest.TestCase):
    def test_both_readers(self):
        fixtures = load_fixtures()
        with tempfile.TemporaryDirectory() as d, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            server.pages = {"/robots.txt": b"User-agent: *\nAllow: /"}
            for scenario in fixtures.scenarios:
                file = (fixtures.docs[scenario.documents[0]].pdf if scenario.kind == "pdf"
                        else next(x.file for x in fixtures.listings if x.name == scenario.name))
                server.pages[scenario.path] = (fixtures.root / file).read_bytes()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.shutdown)
            base = f"http://127.0.0.1:{server.server_port}"
            config = Path(d) / "config.toml"
            config.write_text("[fetch]\nallow_private_ips=true\nper_domain_rps=100\n")
            recipe = Path(d) / "recipe.toml"
            original = RECIPE_PATH.read_text()
            self.assertTrue(tomllib.loads(original)["fast_pdf"])
            for fast in [True, False]:
                recipe.write_text("provenance = true\n" + original.replace(
                    "fast_pdf = true", f"fast_pdf = {str(fast).lower()}"))
                for scenario in fixtures.scenarios:
                    with self.subTest(fast=fast, case=scenario.name):
                        run = subprocess.run(
                            [os.environ.get("PIRGANO_BIN", "target/release/pirgano"), "-c", config,
                             "scrape", scenario.url(base), "--recipe", recipe],
                            env=dict(os.environ, PIRGANO_KEYLESS="1", PIRGANO_CACHE_DIR=d),
                            text=True, capture_output=True, timeout=30)
                        self.assertEqual(run.returncode, 0, run.stderr)
                        output = json.loads(run.stdout)
                        self.assertFalse(output["truncated"])
                        self.assertEqual(len(output["rows"]), len(scenario.documents))
                        for row, doc_id in zip(output["rows"], scenario.documents):
                            expected = fixtures.docs[doc_id]
                            self.assertTrue(row["pdf"].endswith(expected.pdf))
                            sources = json.loads(row["_provenance"])
                            for name, value in expected.fields.items():
                                self.assertEqual(row[name], value)
                                self.assertEqual(sources[name]["url"], row["pdf"])
                                if fast:
                                    self.assertGreater(sources[name]["page"], 0)


if __name__ == "__main__":
    unittest.main()
