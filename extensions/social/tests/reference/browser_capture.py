"""One user-initiated player capture. No uploads outside loopback, no file server."""

from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import re
import secrets
import sys
import time
import webbrowser

MAX_CHUNK = 4 * 1024**2
MAX_BYTES = 128 * 1024**2


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def setup(self):
        super().setup()
        self.connection.settimeout(5)

    def reply(self, status, body=b""):
        self.send_response(status)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; "
            f"frame-src {self.server.frame_src}; connect-src 'self'; frame-ancestors 'none'; "
            "base-uri 'none'; form-action 'none'",
        )
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):
        if self.path != "/" or self.headers.get("Host") != self.server.host:
            return self.reply(404)
        self.reply(200, self.server.page)

    def do_POST(self):
        s = self.server
        if (
            self.headers.get("Host") != s.host
            or self.headers.get("Origin") != "http://" + s.host
            or not secrets.compare_digest(
                self.headers.get("X-Session", "").encode(), s.token.encode()
            )
        ):
            return self.reply(403)
        if self.path == "/cancel":
            s.error = "Browser capture cancelled or unavailable."
            return self.reply(204)
        if self.path == "/finish" and s.total:
            s.finished = True
            return self.reply(204)
        length = self.headers.get("Content-Length", "")
        if (
            self.path != f"/chunk/{s.sequence}"
            or "Transfer-Encoding" in self.headers
            or not re.fullmatch("[0-9]{1,8}", length)
        ):
            return self.reply(400)
        size = int(length)
        if not 0 < size <= MAX_CHUNK or s.total + size > MAX_BYTES:
            s.error = "Browser capture exceeds the byte limit."
            return self.reply(413)
        packet = self.rfile.read(size)
        if len(packet) != size or (not s.total and not packet.startswith(b"\x1aE\xdf\xa3")):
            s.error = "Invalid browser stream."
            return self.reply(400)
        s.total += size
        s.sequence += 1
        s.idle = time.monotonic() + 30
        if not s.feed(packet):
            s.finished = True
            return self.reply(205)
        self.reply(204)


def capture(platform, post_id, audio, feed, *, visual=True):
    patterns = {"tiktok": r"[0-9]{1,24}", "youtube": r"[a-zA-Z0-9_-]{11}"}
    if platform not in patterns or not re.fullmatch(patterns[platform], post_id):
        raise ValueError("Expected a TikTok or YouTube video ID.")
    page = (Path(__file__).resolve().parents[2] / "capture.html").read_text(encoding="utf-8")
    with HTTPServer(("127.0.0.1", 0), Receiver) as server:
        youtube = platform == "youtube"
        server.frame_src = "'none'" if youtube else "https://www.tiktok.com"
        server.page = (
            page.replace("__YOUTUBE__", str(youtube).lower())
            .replace("__VISUAL__", str(visual).lower())
            .replace("__POST__", post_id)
            .replace("__AUDIO__", str(audio).lower())
            .encode()
        )
        server.host = "127.0.0.1:" + str(server.server_port)
        server.token = secrets.token_urlsafe(32)
        server.timeout = 0.5
        server.total = server.sequence = 0
        server.feed = feed
        server.error = None
        server.finished = False
        link = "http://" + server.host + "/#" + server.token
        deadline = time.monotonic() + 1050
        server.idle = time.monotonic() + 120
        if not webbrowser.open_new_tab(link):
            if not sys.stderr.isatty():
                raise ValueError("Open a desktop browser for interactive capture.")
            print("Open this private session in Chromium:", link, file=sys.stderr)
        while not server.finished and not server.error:
            if time.monotonic() > min(deadline, server.idle):
                raise ValueError("Browser capture timed out.")
            server.handle_request()
        if server.error:
            raise ValueError(server.error)
