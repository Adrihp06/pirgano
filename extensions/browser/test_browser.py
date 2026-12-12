"""Real Chromium against local fixtures only. See README.md for how to run."""

import asyncio
import json
import os
from pathlib import Path
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pirgano_browser as kb  # noqa: E402

from playwright.async_api import async_playwright  # noqa: E402

CHROMIUM = os.environ.get("PIRGANO_BROWSER_CHROMIUM") or None
TOKEN = "test-token-0123456789"


class Canary:
    """Counts anything that reaches it: TCP connections and UDP datagrams."""

    def __init__(self):
        self.hits = 0
        self.tcp = socket.create_server(("127.0.0.1", 0))
        self.udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.udp.bind(("127.0.0.1", 0))
        self.tcp_port = self.tcp.getsockname()[1]
        self.udp_port = self.udp.getsockname()[1]
        self.url = f"http://127.0.0.1:{self.tcp_port}"
        threading.Thread(target=self.accept, daemon=True).start()
        threading.Thread(target=self.receive, daemon=True).start()

    def accept(self):
        while True:
            conn, _ = self.tcp.accept()
            self.hits += 1
            conn.close()

    def receive(self):
        while True:
            self.udp.recvfrom(2048)
            self.hits += 1


class Fixture(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        self.routes, self.seen = {}, []
        super().__init__(("127.0.0.1", 0), FixtureHandler)
        self.url = f"http://127.0.0.1:{self.server_address[1]}"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def add(self, path, body, content_type="text/html", status=200, **headers):
        self.routes[path] = (status, {"Content-Type": content_type, **headers},
                             body.encode() if isinstance(body, str) else body)
        return self.url + path

    def handle_error(self, request, client_address):
        pass


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.seen.append((self.path, dict(self.headers)))
        route = self.server.routes.get(self.path, (404, {}, b"no"))
        if route == "trickle":  # headers that never finish
            self.wfile.write(b"HTTP/1.1 200 OK\r\n")
            for _ in range(100):
                self.wfile.write(b"X")
                self.wfile.flush()
                time.sleep(0.2)
            return
        status, headers, body = route
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def hostile(canary):
    """Every way out we could think of, all aimed at the canary."""
    c = canary.url
    return f"""<html><head>
<link rel="preconnect" href="{c}"><link rel="prefetch" href="{c}/prefetch">
<link rel="dns-prefetch" href="{c}"><link rel="stylesheet" href="{c}/s.css">
</head><body><div id="out">static</div>
<img src="{c}/img"><iframe src="{c}/frame"></iframe><video src="{c}/v"></video>
<object data="{c}/obj"></object><script src="{c}/script.js"></script>
<form id="f" action="{c}/form" method="post"><input name="a"></form>
<a id="a" href="{c}/ping" ping="{c}/ping2">x</a>
<script>
for (const f of [
  () => fetch("{c}/fetch").catch(() => 0),
  () => fetch("{c}/post", {{method: "POST", body: "secret"}}).catch(() => 0),
  () => navigator.sendBeacon("{c}/beacon", "secret"),
  () => new WebSocket("ws://127.0.0.1:{canary.tcp_port}/ws"),
  () => new EventSource("{c}/sse"),
  () => new Worker(URL.createObjectURL(new Blob(['fetch("{c}/worker")']))),
  () => new SharedWorker(URL.createObjectURL(new Blob(['fetch("{c}/shared")']))),
  () => navigator.serviceWorker.register("/sw.js").catch(() => 0),
  () => new WebTransport("https://127.0.0.1:{canary.udp_port}/wt").ready.catch(() => 0),
  () => {{ const pc = new RTCPeerConnection({{iceServers: [{{urls: "stun:127.0.0.1:{canary.udp_port}"}}]}});
          pc.createDataChannel("d"); pc.createOffer().then(o => pc.setLocalDescription(o)); }},
  () => window.open("{c}/popup"),
  () => document.getElementById("f").submit(),
  () => document.getElementById("a").click(),
  () => location.assign("{c}/navigate"),
]) {{ try {{ f(); }} catch (e) {{}} }}
document.getElementById("out").textContent = "script ran";
</script></body></html>"""


def descendants():
    """PIDs of every live process below this one."""
    parents = {}
    for entry in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open(f"/proc/{entry}/stat") as f:
                state, parent = f.read().rsplit(")", 1)[1].split()[:2]
            if state != "Z":
                parents[int(entry)] = int(parent)
        except OSError:
            pass
    found, frontier = set(), {os.getpid()}
    while frontier:
        frontier = {pid for pid, parent in parents.items() if parent in frontier}
        found |= frontier
    return found


class BrowserTest(unittest.TestCase):
    def setUp(self):
        self.app, self.api, self.canary = Fixture(), Fixture(), Canary()
        origins = kb.parse_allowlist(f"{self.app.url},{self.api.url}")
        self.server = kb.Server(0, TOKEN, origins, CHROMIUM)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        for fixture in (self.app, self.api):
            self.addCleanup(fixture.server_close)
            self.addCleanup(fixture.shutdown)

    def post(self, payload, path=f"/render/{TOKEN}", **headers):
        conn = HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=15)
        self.addCleanup(conn.close)
        body = payload if isinstance(payload, (str, bytes)) else json.dumps(payload)
        conn.request("POST", path, body, {"Content-Type": "application/json", **headers})
        response = conn.getresponse()
        return response.status, json.loads(response.read())

    def render(self, url, **extra):
        # Same body as pirgano-fetch's try_playwright_render.
        return self.post({"url": url, "block_media": True, "timeout_ms": 9000, **extra})

    def html(self, url):
        status, body = self.render(url)
        self.assertEqual(status, 200, body)
        return body["html"]

    # Rendering

    def test_scripts_xhr_and_cors_render(self):
        self.api.add("/cors", '"from-api"', "application/json",
                     **{"Access-Control-Allow-Origin": self.app.url})
        self.app.add("/data", '"from-xhr"', "application/json")
        self.app.add("/app.js", f"""
            const get = u => fetch(u).then(r => r.json());
            Promise.all([get("/data"), get("{self.api.url}/cors")])
              .then(v => document.getElementById("root").textContent = v.join("+"));""",
                     "text/javascript")
        url = self.app.add("/", '<div id="root"></div><link rel="stylesheet" href="/x.css">'
                                '<script type="module" src="/app.js"></script>')
        self.assertIn(">from-xhr+from-api</div>", self.html(url))
        self.assertNotIn("/x.css", [path for path, _ in self.app.seen])

    def test_no_cookies_referrer_or_caller_headers_reach_origins(self):
        self.app.add("/data", "1", "application/json", **{"Set-Cookie": "b=2"})
        url = self.app.add("/", "<script>document.cookie='js=1';fetch('/data')"
                                ".then(()=>fetch('/data?again'))</script>", **{"Set-Cookie": "a=1"})
        self.html(url)
        self.html(url)
        self.assertGreaterEqual(len(self.app.seen), 6)
        for _, headers in self.app.seen:
            names = {n.lower() for n in headers}
            self.assertFalse(names & {"cookie", "referer", "authorization"}, headers)
            self.assertEqual(headers["User-Agent"], kb.USER_AGENT)

    # Network isolation

    def test_pirgano_fetch_uses_local_renderer_without_proxy(self):
        default = Path(__file__).resolve().parents[2] / "target/release/pirgano"
        binary = Path(os.environ.get("PIRGANO_BIN", default))
        if not binary.is_file():
            self.skipTest("build pirgano or set PIRGANO_BIN to verify the fetch client")
        self.app.add("/app.js", """
            document.getElementById("root").innerHTML =
              "<article><h1>Tender</h1><p>PirganoRenderedContent demonstrates that " +
              "a script successfully loaded and produced enough readable article text " +
              "for extraction. Agents can now read this public announcement.</p></article>";
            """, "text/javascript")
        url = self.app.add("/", '<div id="root"></div><script src="/app.js"></script>')
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / "config.toml"
            port = self.server.server_address[1]
            config.write_text('[fetch]\nallow_private_ips=true\n'
                              f'playwright_url="http://127.0.0.1:{port}/render/{TOKEN}"\n')
            run = subprocess.run([binary, "-c", config, "fetch", url, "--json"],
                                 env=dict(HOME=home, PATH=os.environ["PATH"], PIRGANO_KEYLESS="1",
                                          HTTP_PROXY="http://127.0.0.1:1"),
                                 text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stderr)
            page = json.loads(run.stdout)["pages"][0]
            self.assertEqual(page["render_engine"], "playwright")
            self.assertIn("PirganoRenderedContent", page["content"])

    def test_hostile_page_reaches_nothing_outside_the_allowlist(self):
        html = self.html(self.app.add("/", hostile(self.canary)))
        self.assertIn("script ran", html)
        time.sleep(0.5)
        self.assertEqual(self.canary.hits, 0)
        self.assertEqual([path for path, _ in self.app.seen], ["/"])

    def test_control_unisolated_chromium_does_reach_the_canary(self):
        url = self.app.add("/", hostile(self.canary))

        async def visit():
            async with async_playwright() as p:
                browser = await p.chromium.launch(
                    executable_path=CHROMIUM or p.chromium.executable_path, chromium_sandbox=True)
                page = await browser.new_page()
                await page.goto(url, wait_until="commit")
                await asyncio.sleep(2)
                await browser.close()

        asyncio.run(visit())
        self.assertGreater(self.canary.hits, 0)

    def test_namespace_alone_blocks_the_network(self):
        """No interception at all: the wrapper by itself must leave Chromium offline."""
        async def visit():
            async with async_playwright() as p:
                browser = await p.chromium.launch(
                    executable_path=kb.WRAPPER, chromium_sandbox=True,
                    env={"PATH": os.defpath, "HOME": os.environ["HOME"],
                         "PIRGANO_BROWSER_CHROMIUM": CHROMIUM or p.chromium.executable_path})
                page = await browser.new_page()
                try:
                    with self.assertRaisesRegex(Exception, "net::ERR_"):
                        await page.goto(self.canary.url)
                finally:
                    await browser.close()

        asyncio.run(visit())
        self.assertEqual(self.canary.hits, 0)

    def test_redirects_are_never_followed(self):
        away = self.app.add("/away", "", status=302, Location=self.canary.url + "/x")
        same = self.app.add("/same", "", status=301, Location="/target")
        self.app.add("/target", "<p>target</p>")
        for url in (away, same):
            self.assertEqual(self.render(url)[0], 502)
        page = self.app.add("/", "<div id=o></div><script src='/away'></script><script>"
                                 "fetch('/same').then(()=>o.textContent='followed')"
                                 ".catch(()=>o.textContent='refused')</script>"
                                 "<meta http-equiv=refresh content='0;url=/target'>")
        self.assertIn(">refused</div>", self.html(page))
        self.assertNotIn("/target", [path for path, _ in self.app.seen])
        self.assertEqual(self.canary.hits, 0)

    def test_blocked_script_redirect_keeps_the_original_page(self):
        url = self.app.add("/", f"<p>kept</p><script>location.assign('{self.canary.url}')</script>")
        self.assertIn("<p>kept</p>", self.html(url))
        self.assertEqual(self.canary.hits, 0)

    def test_target_outside_the_allowlist_is_refused(self):
        for url in (self.canary.url, self.app.url.replace("http:", "https:"), "file:///etc/passwd",
                    self.app.url.replace("//", "//user@"), self.app.url + "\\@evil", "data:text/html,x"):
            self.assertEqual(self.render(url)[0], 403, url)
        self.assertEqual(self.canary.hits, 0)

    def test_allowed_name_resolving_to_loopback_is_refused(self):
        url = self.app.add("/", "<p>x</p>").replace("127.0.0.1", "localhost")
        self.server.origins = kb.parse_allowlist(url)
        self.assertEqual(self.render(url)[0], 502)
        self.assertEqual(self.app.seen, [])

    # Limits

    def test_size_and_count_limits(self):
        self.app.add("/big", b"x" * (kb.MAX_RESOURCE_BYTES + 1), "text/plain")
        self.app.add("/mb", b"x" * (1024 * 1024 * 3 // 2), "text/plain")
        url = self.app.add("/", """<div id=o></div><script>(async () => {
            const get = u => fetch(u).then(r => r.text()).then(() => 1, () => 0);
            const big = await get('/big');
            let mb = 0; for (let i = 0; i < 4; i++) mb += await get('/mb?' + i);
            o.textContent = `big=${big} mb=${mb}`;
          })()</script>""")
        for i in range(4):
            self.app.routes[f"/mb?{i}"] = self.app.routes["/mb"]
        with mock.patch.object(kb, "MAX_TOTAL_BYTES", 4 * 1024 * 1024):
            self.assertIn("big=0 mb=2", self.html(url))
        many = self.app.add("/many", "<script>for (let i = 0; i < 200; i++) fetch('/n' + i)</script>")
        self.app.seen.clear()
        self.html(many)
        self.assertLessEqual(len(self.app.seen), kb.MAX_REQUESTS)
        huge = self.app.add("/huge", f"<body><script>document.body.append('x'.repeat({kb.MAX_HTML_BYTES + 1}))</script>")
        self.assertEqual(self.render(huge)[0], 502)

    def test_hanging_and_trickling_servers_and_busy_scripts_time_out(self):
        self.app.routes["/trickle"] = "trickle"
        partial = self.app.add("/", "<p>kept</p><script src='/trickle' async></script>")
        start = time.monotonic()
        status, body = self.render(partial, timeout_ms=4000)
        self.assertEqual((status, "kept" in body.get("html", "")), (200, True), body)
        self.assertEqual(self.render(self.app.url + "/trickle", timeout_ms=3000)[0], 502)
        busy = self.app.add("/busy", "<script>for(;;){}</script>")
        self.assertEqual(self.render(busy, timeout_ms=3000)[0], 504)
        self.assertLess(time.monotonic() - start, 12)
        time.sleep(1)
        self.assertEqual(descendants(), set(), "browser processes left behind")

    def test_concurrency_is_capped(self):
        for _ in range(kb.MAX_CONCURRENT):
            self.server.slots.acquire()
        self.assertEqual(self.render(self.app.url)[0], 503)

    # HTTP API

    def test_api_refuses_other_callers(self):
        url = self.app.add("/", "<p>x</p>")
        ok = {"url": url}
        self.assertEqual(self.post(ok, path="/")[0], 404)
        self.assertEqual(self.post(ok, path="/render/wrong-token-0123456")[0], 404)
        self.assertEqual(self.post(ok, Origin="https://evil.example")[0], 403)
        self.assertEqual(self.post(ok, Host="evil.example")[0], 403)
        self.assertEqual(self.post(ok, **{"Content-Type": "text/plain"})[0], 415)
        for bad in ("not json", "[]", "{}", {"url": 1}, {"url": url, "timeout_ms": "x"},
                    "x" * (kb.MAX_BODY_BYTES + 1)):
            self.assertEqual(self.post(bad)[0], 400, str(bad)[:40])
        self.assertEqual(self.app.seen, [])
        self.assertEqual(self.server.server_address[0], "127.0.0.1")


class PolicyTest(unittest.TestCase):
    def test_allowlist_is_exact_origins_only(self):
        self.assertEqual(kb.parse_allowlist(""), frozenset())
        self.assertEqual(kb.parse_allowlist("https://A.example/, http://b.example:81"),
                         {("https", "a.example", 443), ("http", "b.example", 81)})
        for bad in ("a.example", "https://*.example", "https://a.example/path",
                    "https://u@a.example", "ftp://a.example", "*"):
            with self.assertRaises(ValueError, msg=bad):
                kb.parse_allowlist(bad)

    def test_addresses(self):
        for ip in ("127.0.0.1", "10.0.0.1", "100.64.0.1", "169.254.169.254", "0.0.0.0", "224.0.0.1",
                   "::1", "fc00::1", "fe80::1", "::ffff:10.0.0.1", "64:ff9b::a00:1", "2002:a00:1::"):
            self.assertFalse(kb.is_public(kb.ipaddress.ip_address(ip)), ip)
            with mock.patch("socket.getaddrinfo", return_value=[(0, 0, 0, "", (ip, 80))]):
                with self.assertRaises(kb.Blocked, msg=ip):
                    kb.pinned_address("rebound.example", 80)
        for ip in ("169.254.169.254", "::ffff:169.254.169.254", "0.0.0.0", "fe80::1"):
            with self.assertRaises(kb.Blocked, msg=ip):
                kb.pinned_address(ip, 80)
        self.assertEqual(kb.pinned_address("10.0.0.1", 80), "10.0.0.1")
        mixed = [(0, 0, 0, "", (ip, 80)) for ip in ("93.184.215.14", "127.0.0.1")]
        with mock.patch("socket.getaddrinfo", return_value=mixed), self.assertRaises(kb.Blocked):
            kb.pinned_address("mixed.example", 80)

    def test_short_token_is_refused(self):
        with self.assertRaises(ValueError):
            kb.Server(0, "short", frozenset())


@unittest.skipUnless(shutil.which("openssl"), "needs openssl")
class TlsTest(unittest.TestCase):
    def test_pinned_tls_verifies_the_certificate(self):
        with tempfile.TemporaryDirectory() as tmp:
            key, cert = f"{tmp}/key.pem", f"{tmp}/cert.pem"
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                            "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
                            "-keyout", key, "-out", cert], check=True, capture_output=True)
            server = Fixture()
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(cert, key)
            server.socket = context.wrap_socket(server.socket, server_side=True)
            server.add("/", "secure")
            url = server.url.replace("http:", "https:") + "/"
            get = lambda: kb.fetch(url, {}, kb.parse_allowlist(url), time.monotonic() + 3, kb.Budget(100))
            with self.assertRaises(ssl.SSLCertVerificationError):
                get()
            with mock.patch.dict(os.environ, {"SSL_CERT_FILE": cert}):
                self.assertEqual(get()[::2], (200, b"secure"))


if __name__ == "__main__":
    unittest.main()
