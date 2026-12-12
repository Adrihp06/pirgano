"""Offline smoke tests for discovery, validators, PDF changes and snapshot integrity."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest

from test_scrape_cli import BIN, pdf


class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        status, content_type = 200, "text/html"
        if self.path == "/robots.txt":
            body = b"User-agent: *\nAllow: /"
        elif self.path == "/":
            body = b'<ul><li hidden><b>secret</b><a href="/evil">PDF</a></li>'
            for item in self.server.items:
                body += f'<li><b>{item}</b><a href="/{item}.pdf">PDF</a></li>'.encode()
            body += b'</ul><table><tr><th>id</th></tr><tr><td>12</td></tr></table>'
            if self.server.partial:
                body += b'<a rel="next" href="/missing">Next</a>'
        elif self.path.endswith(".pdf"):
            tag = f'"{self.server.version}"'
            content_type = "application/pdf"
            if self.headers.get("If-None-Match") == tag:
                status, body = 304, b""
            else:
                self.server.bodies += 1
                body = pdf().replace(b"12345", self.server.version.encode())
        else:
            status, body = 404, b""
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        if content_type == "application/pdf":
            self.send_header("ETag", tag)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Watch(unittest.TestCase):
    def test_watch(self):
        with tempfile.TemporaryDirectory() as d, ThreadingHTTPServer(("127.0.0.1", 0), Site) as site:
            site.items, site.bodies, site.version, site.partial = ["a", "b"], 0, "12345", False
            threading.Thread(target=site.serve_forever, daemon=True).start()
            self.addCleanup(site.shutdown)
            url = f"http://127.0.0.1:{site.server_port}/"
            cfg, recipe = Path(d) / "local", Path(d) / "recipe"
            cfg.write_text("[fetch]\nallow_private_ips=true\nper_domain_rps=100\n")
            recipe.write_text('''item="li"
pdf="pdf"
fast_pdf=true
provenance=true
next="a[rel=next]"
[fields]
id="b"
pdf="a@href"
[captures]
amount="Total: ([0-9]+)"
[types]
amount="amount"
''')
            def call(command, *args, fail=False):
                proc = subprocess.run([BIN, "-c", cfg, command, url, *args], capture_output=True,
                                      env=dict(os.environ, PIRGANO_CACHE_DIR=d, PIRGANO_KEYLESS="1"),
                                      text=True, timeout=20)
                if fail:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn("incomplete scan", proc.stderr)
                    return
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return json.loads(proc.stdout)

            def poll(fail=False):
                return call("watch", "--recipe", recipe, "--changes-only", "--pages", "2",
                            "--key", "id", fail=fail)

            auto = call("scrape", "--auto")
            self.assertTrue(auto["tables"])
            self.assertEqual(len(auto["documents"]), 2)
            self.assertEqual(site.bodies, 0)
            first = poll()
            self.assertNotIn("rows", first)
            self.assertEqual([x["id"] for x in first["changes"]], ["a", "b"])
            row = first["changes"][0]["row"]
            self.assertEqual(json.loads(row["_provenance"])["amount"]["page"], 1)
            self.assertEqual(poll()["changes"], [])
            self.assertEqual(site.bodies, 2)
            self.assertEqual(json.loads(row["_listing_provenance"])["id"]["selector"], "b")
            site.items, site.partial = ["a"], True
            poll(fail=True)
            site.partial = False
            site.version = "67890"
            delta = poll()["changes"]
            self.assertEqual([x["kind"] for x in delta], ["updated", "removed"])
            self.assertEqual(delta[0]["row"]["amount"], "67890")
            self.assertEqual(delta[0]["previous"]["amount"], "12345")
            self.assertEqual(site.bodies, 3)


if __name__ == "__main__":
    unittest.main()
