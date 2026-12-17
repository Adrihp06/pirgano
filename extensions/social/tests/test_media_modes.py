"""Offline media modes, including the loopback protocol with a synthetic browser."""

import http.client
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
import adapters
import browser_capture
import media_pipeline
import pirgano_social as cli

ROOT = Path(__file__).resolve().parent / "reference"
URL = "https://www.tiktok.com/@demo/video/1234"
FILE = "https://media.example.org/sample.webm"


def invoke(*args):
    with patch.object(sys, "argv", ["extract", *args]):
        return cli.main()


class Modes(unittest.TestCase):
    def test_no_implicit_browser_or_file_from_search(self):
        with patch.object(cli, "public_source", side_effect=ValueError("blocked")), patch.object(
            browser_capture, "capture"
        ) as browser, patch.object(media_pipeline, "read_input", return_value=(FILE, None, {})):
            with self.assertRaises(ValueError):
                invoke("-", "--frames", "out")
            with self.assertRaises(ValueError):
                invoke(URL, "--media-source", "direct", "--ocr")
            browser.assert_not_called()

    def test_no_credentials_or_signed_file(self):
        for raw in [
            FILE + "?private=123",
            FILE + "#key",
            "https://user@site.org/a.mp4",
            "https://v1.tiktokcdn.com/video/test.mp4",
        ]:
            with self.assertRaisesRegex(ValueError, "unsigned"):
                invoke(raw, "--media-source", "direct", "--ocr")

    def test_mode_conflicts(self):
        for opts in [
            ["--media-source", "stdin", URL],
            ["--media-source", "stdin", "--pick", "1", "-"],
            ["--media-source", "browser", "--media", "test.mp4"],
            ["--media-source", "direct", "--allow-browser", URL],
            ["--duration", "901", FILE],
        ]:
            with patch.object(sys, "stderr"), self.assertRaises(SystemExit):
                invoke("--ocr", *opts)

    def test_explicit_file_route(self):
        with patch.object(
            media_pipeline, "decode", return_value={"video": "empty"}
        ) as decoder, patch.object(media_pipeline, "decoder", return_value={}):
            doc = invoke(FILE, "--ocr", "--media-source", "direct")
            self.assertEqual(doc["origin"], "public_file")
            self.assertEqual(decoder.call_args.args[-1], "file")


@unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
class Streams(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.webm = subprocess.check_output(
            [
                "ffmpeg",
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=8:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=3",
                "-c:v",
                "libvpx",
                "-threads",
                "1",
                "-c:a",
                "libopus",
                "-f",
                "webm",
                "pipe:1",
            ],
            timeout=20,
        )

    def test_stdin(self):
        for opts in [["--media-source", "stdin"], ["-", "--duration", "3"]]:
            proc = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    "-B",
                    str(ROOT / "pirgano_social.py"),
                    "--frames",
                    str(self.work),
                    *opts,
                ],
                input=self.webm,
                capture_output=True,
                timeout=20,
                check=True,
            )
            doc = json.loads(proc.stdout)
            self.assertEqual(doc["branches"], {"frames": "ok"}, doc)
            self.assertTrue(doc["source"].startswith("urn:uuid:"))
            self.assertEqual(doc["sampling"]["duration_ms"], 3000 if "--duration" in opts else None)
            self.assertTrue(all(f["start_ms"] < 3000 for f in doc["frames"]))

    def test_browser_receiver(self):
        self.run_receiver(URL)

    def test_youtube_receiver(self):
        self.run_receiver("https://www.youtube.com/shorts/0123456789A")

    def run_receiver(self, url):
        from test_resources import YT
        from test_youtube import sabr

        yt = url != URL
        # No browser, real screen, external requests or model files.
        faults = []

        def sender(link):
            u = urlsplit(link)

            def request(path, body=b"", **headers):
                conn = http.client.HTTPConnection(u.hostname, u.port, timeout=6)
                try:
                    defaults = {"Origin": "http://" + u.netloc, "X-Session": u.fragment}
                    conn.request(
                        "GET" if path == "/" else "POST", path, body, {**defaults, **headers}
                    )
                    res = conn.getresponse()
                    if path == "/" and yt:
                        self.assertIn("frame-src 'none'", res.getheader("Content-Security-Policy"))
                    return res.status, res.read()
                finally:
                    conn.close()

            try:
                status, body = request("/")
                self.assertEqual(status, 200)
                if yt:
                    self.assertIn(b"const youtube = true", body)
                    self.assertIn(b"watch?v=0123456789A", body)
                    self.assertIn(b"Start analysis", body)
                    self.assertNotIn(b"__POST__", body)
                else:
                    self.assertIn(b"player/v1/1234", body)
                self.assertIn(b"audio = true", body)
                self.assertNotIn(u.fragment.encode(), body)
                for bad in [
                    {"X-Session": "other"},
                    {"Origin": "https://example.org"},
                    {"Host": "evil.local"},
                ]:
                    self.assertEqual(request("/cancel", **bad)[0], 403)
                self.assertEqual(request("/chunk/1", b"bad")[0], 400)
                self.assertEqual(request("/chunk/0", self.webm[:500])[0], 204)
                self.assertEqual(request("/chunk/1", self.webm[500:])[0], 204)
                self.assertEqual(request("/finish")[0], 204)
            except Exception as exc:
                faults.append(exc)
                request("/cancel")

        def launch(link):
            threading.Thread(target=sender, args=(link,), daemon=True).start()
            return True

        def voice(wav, language, engine):
            self.assertGreater(wav.stat().st_size, 80000)
            return [dict(text="spoken", start_ms=0, end_ms=500)]

        with patch.object(
            cli,
            "public_source",
            side_effect=None if yt else ValueError("missing"),
            return_value=(YT, sabr()),
        ), patch.object(adapters, "check_voice"), patch.object(
            browser_capture.webbrowser, "open_new_tab", side_effect=launch
        ), patch.object(adapters, "transcribe", side_effect=voice):
            doc = invoke(
                url, "--media-source", "browser", "--frames", str(self.work), "--transcribe"
            )
        self.assertFalse(faults, faults)
        self.assertEqual(doc["branches"], {"frames": "ok", "transcript": "ok"}, doc)
        self.assertEqual(doc["media_mode"], "browser")
        ref = next(x for x in doc["evidence"] if x["pointer"] == "/transcript/0/text")
        self.assertEqual(ref["source"], YT if yt else URL)
        self.assertEqual(ref["timeline"], "tab_capture")
        if yt:
            self.assertIs(doc["capture_verified"], False)
            self.assertIs(ref["capture_verified"], False)
        self.assertNotIn("127.0.0.1", json.dumps(doc))
        self.assertTrue(all(f.suffix == ".png" for f in self.work.iterdir()))

    def test_auto_fallback_and_cancellation(self):
        player = {
            "id": "1234",
            "author": "demo",
            "desc": "caption",
            "video": {
                "duration": 3,
                "playAddr": "https://v16-webapp-prime.tiktok.com/key/video/tos/a/?token=PRIVATE",
            },
        }
        html = '<script id="SIGI_STATE">' + json.dumps({"itemStruct": player}) + "</script>"
        with patch.object(cli, "public_source", return_value=(URL, html)), patch.object(
            media_pipeline,
            "decode",
            side_effect=[
                media_pipeline.SourceFailure("public source failed (HTTP 403)"),
                ValueError("Browser capture cancelled."),
            ],
        ) as read:
            doc = invoke(URL, "--media-source", "auto", "--allow-browser", "--ocr")
        self.assertEqual([x.args[-1] for x in read.call_args_list], ["direct", "browser"])
        self.assertEqual(doc["description"], "caption")
        self.assertEqual(doc["branches"], {"ocr": "unavailable"})
        self.assertNotIn("PRIVATE", json.dumps(doc))
        self.assertIn("cancelled", str(doc["warnings"]))
