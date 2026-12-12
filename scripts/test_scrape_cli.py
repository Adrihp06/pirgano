"""Offline CLI integration check. Run after cargo build --release."""
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest

BIN = os.environ.get("PIRGANO_BIN", "target/release/pirgano")


def pdf():
    text = b"BT /F1 14 Tf 50 700 Td (Total: 12345 EUR) Tj ET"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(text), text),
    ]
    data = b"%PDF-1.4\n"
    xref = b"xref\n0 6\n0000000000 65535 f \n"
    for i, body in enumerate(objects, 1):
        xref += b"%010d 00000 n \n" % len(data)
        data += b"%d 0 obj\n%s\nendobj\n" % (i, body)
    return data + xref + b"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % len(data)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.urls.append(self.path)
        pages = {
            "/robots.txt": b"User-agent: *\nDisallow: /hidden",
            "/": b'<li><b>A, "B"</b><a href="/file">PDF</a></li><a rel="next" href="/2">2</a>',
            "/2": b'<li><b>C</b><a href="/file">PDF</a></li><a rel="next" href="/">1</a>',
            "/bad": b'<li><b>C</b><a href="/hidden">PDF</a></li>',
            "/file": pdf(),
        }
        self.send_response(200 if self.path in pages else 404)
        self.end_headers()
        self.wfile.write(pages.get(self.path, b""))


class TestScrape(unittest.TestCase):
    def test_pipeline(self):
        with tempfile.TemporaryDirectory() as d, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as srv:
            srv.urls = []
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            self.addCleanup(srv.shutdown)
            cfg = Path(d) / "config.toml"
            cfg.write_text("[fetch]\nallow_private_ips=true\nper_domain_rps=100\n")
            recipe = Path(d) / "test.toml"
            recipe.write_text("""item="li"
next="a[rel=next]"
pdf="doc"
[fields]
name="b"
doc="a@href"
[captures]
amount="Total: ([0-9]+)"
""")

            def run(path, fmt="json", code=0):
                url = f"http://127.0.0.1:{srv.server_port}{path}"
                res = subprocess.run([BIN, "-c", cfg, "scrape", url, "--recipe", recipe,
                                      "--format", fmt, "--pages", "4"],
                                     capture_output=True, text=True, timeout=15)
                self.assertEqual(res.returncode, code, res.stderr)
                return res.stdout

            result = json.loads(run("/"))
            self.assertEqual(result["pages"], 2)
            self.assertEqual(result["warnings"], ["pagination loop"])
            self.assertEqual([r["amount"] for r in result["rows"]], ["12345"] * 2)
            self.assertEqual(srv.urls.count("/file"), 1)
            self.assertEqual(next(csv.DictReader(io.StringIO(run("/", "csv"))))["name"], 'A, "B"')
            self.assertIn("robots", json.loads(run("/bad", "jsonl", 1))["_error"])
            self.assertNotIn("/hidden", srv.urls)
            self.assertEqual(json.loads(run("/file", "jsonl"))["amount"], "12345")


if __name__ == "__main__":
    unittest.main()
