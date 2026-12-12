#!/usr/bin/env python3
"""Opt-in loopback JS renderer for Pirgano (`PIRGANO_PLAYWRIGHT_URL`). See README.md.

Chromium has no network. Every request the page makes is intercepted, checked against
the allowlist, and fetched by this process over a connection pinned to a checked IP.
"""

import asyncio
import contextlib
import hmac
import http.client
import ipaddress
import json
import os
import re
import socket
import ssl
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

from playwright.async_api import TimeoutError as PlaywrightTimeout
from playwright.async_api import async_playwright

WRAPPER = str(Path(__file__).resolve().with_name("offline-chromium.sh"))
USER_AGENT = "pirgano-browser/1"

MAX_RENDER_SECS = 8.5  # pirgano's client gives up after 10 s
MAX_RESOURCE_BYTES = 2 * 1024 * 1024
MAX_TOTAL_BYTES = 5 * 1024 * 1024
MAX_HTML_BYTES = 2 * 1024 * 1024
MAX_REQUESTS = 50
MAX_CONCURRENT = 2
MAX_BODY_BYTES = 8192

# Sent with every document: no popups, forms, frames or workers.
DOCUMENT_CSP = "sandbox allow-scripts allow-same-origin; worker-src 'none'; frame-src 'none'; object-src 'none'"

# IPv6 ranges that can smuggle a private IPv4 address past `is_global`.
TUNNELS = [ipaddress.ip_network(n) for n in ("64:ff9b::/96", "64:ff9b:1::/48", "2002::/16", "::/96")]


class Blocked(Exception):
    pass


def origin_of(url):
    """(scheme, host, port) of an http(s) URL, or Blocked."""
    if not url.isascii() or any(c <= " " or c == "\\" for c in url):
        raise Blocked("bad characters in URL")
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError as e:
        raise Blocked("unparseable URL") from e
    if parts.scheme not in ("http", "https") or not parts.hostname or "@" in parts.netloc:
        raise Blocked("only http(s) without credentials")
    return parts.scheme, parts.hostname, port if port is not None else {"http": 80, "https": 443}[parts.scheme]


def parse_allowlist(value):
    """Comma-separated exact origins. Anything else is a configuration error."""
    origins = set()
    for entry in filter(None, (e.strip() for e in value.split(","))):
        parts = urlsplit(entry)
        if "*" in entry or parts.path not in ("", "/") or parts.query or parts.fragment:
            raise ValueError(f"not an exact origin: {entry!r}")
        try:
            origins.add(origin_of(entry))
        except Blocked as e:
            raise ValueError(f"not an exact origin: {entry!r} ({e})") from e
    return frozenset(origins)


def is_public(ip):
    if ip.version == 6:
        if ip.ipv4_mapped:
            return is_public(ip.ipv4_mapped)
        if any(ip in net for net in TUNNELS):
            return False
    return ip.is_global and not ip.is_multicast


def pinned_address(host, port):
    """The one IP to connect to. Private addresses only if the origin is that IP literal."""
    try:
        literal = ipaddress.ip_address(host)
    except ValueError:
        literal = None
    if literal:
        literal = getattr(literal, "ipv4_mapped", None) or literal
        if literal.is_link_local or literal.is_multicast or literal.is_unspecified:
            raise Blocked("address is never allowed")
        return str(literal)
    addresses = [info[4][0] for info in socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)]
    if not addresses or not all(is_public(ipaddress.ip_address(a)) for a in addresses):
        raise Blocked("name resolves to a non-public address")
    return addresses[0]


class PinnedConnection(http.client.HTTPConnection):
    """Connects to `ip`, while Host, SNI and certificate checks use the hostname."""

    def __init__(self, scheme, host, port, ip, timeout):
        self.default_port = 443 if scheme == "https" else 80
        super().__init__(host, port, timeout=timeout)
        self.ip, self.tls = ip, scheme == "https"

    def connect(self):
        self.sock = socket.create_connection((self.ip, self.port), self.timeout)
        if self.tls:
            self.sock = ssl.create_default_context().wrap_socket(self.sock, server_hostname=self.host)


class Budget:
    """Byte budget shared by the parallel downloads of one render."""

    def __init__(self, total):
        self.left, self.lock = total, threading.Lock()

    def spend(self, n):
        with self.lock:
            self.left -= n
            if self.left < 0:
                raise Blocked("total size limit")


def fetch(url, headers, origins, deadline, budget):
    """One GET without cookies, proxies or redirects. Returns (status, headers, body)."""
    origin = origin_of(url)
    if origin not in origins:
        raise Blocked("origin not allowed")
    scheme, host, port = origin
    ip = pinned_address(host, port)
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise Blocked("deadline")
    conn = PinnedConnection(scheme, host, port, ip, remaining)
    watchdog = None
    try:
        conn.connect()

        # Socket timeouts are per read; this also stops a server that trickles bytes.
        def cut(sock=conn.sock):
            with contextlib.suppress(OSError):
                sock.shutdown(socket.SHUT_RDWR)

        watchdog = threading.Timer(max(0, deadline - time.monotonic()), cut)
        watchdog.start()
        parts = urlsplit(url)
        target = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
        conn.request("GET", target, headers={**headers, "User-Agent": USER_AGENT,
                                             "Accept-Encoding": "identity", "Connection": "close"})
        response = conn.getresponse()
        if 300 <= response.status < 400:
            raise Blocked("redirect")
        if response.getheader("Content-Encoding", "identity").lower() != "identity":
            raise Blocked("compressed response")
        if (response.length or 0) > MAX_RESOURCE_BYTES:
            raise Blocked("resource size limit")  # declared too big: do not spend the budget on it
        body = bytearray()
        while chunk := response.read1(65536):
            if len(body) + len(chunk) > MAX_RESOURCE_BYTES:
                raise Blocked("resource size limit")
            budget.spend(len(chunk))
            body += chunk
        if time.monotonic() >= deadline or response.length:
            raise Blocked("deadline or truncated response")
        passed = ("content-type", "content-security-policy", "access-control-allow-origin")
        return response.status, {n: v for n in passed if (v := response.getheader(n))}, bytes(body)
    finally:
        if watchdog:
            watchdog.cancel()
        conn.close()


async def launch(playwright, chromium):
    """Chromium, sandboxed and offline."""
    return await playwright.chromium.launch(
        executable_path=WRAPPER,
        chromium_sandbox=True,  # Playwright's default is --no-sandbox
        args=["--js-flags=--max-old-space-size=256"],
        timeout=15000,
        # The browser gets none of this process's environment (tokens, API keys).
        env={"PATH": os.defpath, "HOME": os.environ.get("HOME", "/nonexistent"),
             "PIRGANO_BROWSER_CHROMIUM": chromium or playwright.chromium.executable_path},
    )


async def render(url, origins, chromium, seconds):
    """Return the DOM of `url` after its JavaScript ran."""
    deadline = time.monotonic() + seconds
    fetch_deadline = deadline - min(1.5, seconds / 3)  # leave time to read the DOM
    budget = Budget(MAX_TOTAL_BYTES)
    requests = 0
    navigated = False

    async def handle(route):
        nonlocal requests, navigated
        request = route.request
        navigation = request.is_navigation_request()
        try:
            requests += 1
            if requests > MAX_REQUESTS or request.method != "GET":
                raise Blocked("request limit or method")
            if navigation:
                # Exactly one navigation: the page we were asked for. No JS or meta redirects.
                if navigated or request.frame is not page.main_frame:
                    raise Blocked("navigation")
                navigated = True
            elif request.resource_type == "stylesheet":
                # Never downloaded; an empty sheet keeps loaders that await CSS working.
                await route.fulfill(status=200, content_type="text/css", body="")
                return
            elif request.resource_type not in ("script", "xhr", "fetch"):
                raise Blocked("resource type")
            sent = {k: v for k, v in request.headers.items() if k in ("accept", "origin")}
            status, headers, body = await asyncio.to_thread(
                fetch, request.url, sent, origins, fetch_deadline, budget)
            if navigation:
                if status != 200 or "html" not in headers.get("content-type", "").lower():
                    raise Blocked("document is not 200 HTML")
                headers["content-security-policy"] = ", ".join(
                    filter(None, [DOCUMENT_CSP, headers.get("content-security-policy")]))
            await route.fulfill(status=status, headers=headers, body=body)
        except Exception:  # anything unexpected is a block
            with contextlib.suppress(Exception):
                await route.abort("aborted" if navigation else "blockedbyclient")

    async with asyncio.timeout(seconds), async_playwright() as playwright:
        browser = await launch(playwright, chromium)
        context = await browser.new_context(
            service_workers="block", accept_downloads=False, user_agent=USER_AGENT)
        await context.route("**/*", handle)
        page = await context.new_page()
        # Only wait for "commit": a blocked JS redirect during parsing never fires DOMContentLoaded.
        await page.goto(url, wait_until="commit", timeout=0)
        with contextlib.suppress(PlaywrightTimeout):
            idle = max(0.1, fetch_deadline - time.monotonic())
            await page.wait_for_load_state("networkidle", timeout=idle * 1000)
        if origin_of(page.url) != origin_of(url):
            raise Blocked("page left its origin")
        html = await page.content()
        await browser.close()
    if len(html.encode("utf-8", "replace")) > MAX_HTML_BYTES:
        raise Blocked("rendered HTML size limit")
    return html


async def check_browser(chromium):
    """Fail at startup, not on the first request, if Chromium cannot run isolated."""
    async with async_playwright() as playwright:
        await (await launch(playwright, chromium)).close()


class Handler(BaseHTTPRequestHandler):
    timeout = 5

    def reply(self, status, payload):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        server = self.server
        port = server.server_address[1]
        # Loopback is reachable by web pages too: refuse DNS rebinding and browser requests.
        if self.headers.get("Host") not in (f"127.0.0.1:{port}", f"localhost:{port}") or "Origin" in self.headers:
            return self.reply(403, {"error": "forbidden"})
        if not hmac.compare_digest(self.path.encode(), f"/render/{server.token}".encode()):
            return self.reply(404, {"error": "not found"})
        if self.headers.get_content_type() != "application/json":
            return self.reply(415, {"error": "expected application/json"})
        try:
            length = int(self.headers.get("Content-Length", ""))
            if not 0 < length <= MAX_BODY_BYTES:
                raise ValueError
            payload = json.loads(self.rfile.read(length))
            url = payload["url"]
            seconds = min(max(1.0, float(payload.get("timeout_ms", 8500)) / 1000), MAX_RENDER_SECS)  # NaN -> 1.0
            if not isinstance(url, str):
                raise ValueError
        except (ValueError, KeyError, TypeError, AttributeError):
            return self.reply(400, {"error": "bad request"})
        try:
            if origin_of(url) not in server.origins:
                raise Blocked
        except Blocked:
            return self.reply(403, {"error": "origin not allowed"})
        if not server.slots.acquire(blocking=False):
            return self.reply(503, {"error": "busy"})
        try:
            html = asyncio.run(render(url, server.origins, server.chromium, seconds))
        except Exception as e:
            # Never log or echo URLs or page content; exception messages can contain both.
            print(f"render failed: {type(e).__name__}", file=sys.stderr, flush=True)
            return self.reply(504 if isinstance(e, TimeoutError) else 502, {"error": "render failed"})
        finally:
            server.slots.release()
        self.reply(200, {"html": html})

    def log_message(self, *args):
        pass


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, port, token, origins, chromium=None):
        if not re.fullmatch(r"[A-Za-z0-9_-]{16,}", token):
            raise ValueError("token must be at least 16 characters of A-Z a-z 0-9 _ -")
        self.token, self.origins, self.chromium = token, origins, chromium
        self.slots = threading.BoundedSemaphore(MAX_CONCURRENT)
        super().__init__(("127.0.0.1", port), Handler)  # loopback only, not configurable

    def handle_error(self, request, client_address):
        print(f"request failed: {sys.exc_info()[0].__name__}", file=sys.stderr, flush=True)


def main():
    try:
        origins = parse_allowlist(os.environ.get("PIRGANO_BROWSER_ALLOW_ORIGINS", ""))
        chromium = os.environ.get("PIRGANO_BROWSER_CHROMIUM") or None
        server = Server(int(os.environ.get("PIRGANO_BROWSER_PORT", "8765")),
                        os.environ.get("PIRGANO_BROWSER_TOKEN", ""), origins, chromium)
        asyncio.run(check_browser(chromium))
    except Exception as e:
        sys.exit(f"pirgano-browser: cannot start: {e}")
    if not origins:
        print("pirgano-browser: PIRGANO_BROWSER_ALLOW_ORIGINS is empty, every render is refused", file=sys.stderr)
    print(f"pirgano-browser: 127.0.0.1:{server.server_address[1]}, {len(origins)} allowed origin(s)",
          file=sys.stderr, flush=True)
    with contextlib.suppress(KeyboardInterrupt):
        server.serve_forever()


if __name__ == "__main__":
    main()
