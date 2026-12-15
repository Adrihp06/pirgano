import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from captions import parse_captions, select_track
import evidence
import adapters
import pirgano_social as cli

ROOT = Path(__file__).resolve().parents[1]
URL = "https://www.tiktok.com/@demo/video/1234"
TEXT = "旅" * 202 + " 📍八昌\nFirst stop. " + "x " * 920 + "Final stop."


class Captions(unittest.TestCase):
    def test_formats(self):
        for text in [
            "WEBVTT\n\n1\n00:01.100 --> 00:02.500 align:start\n<b>八昌</b> &amp; me",
            "1\r\n00:00:01,100 --> 00:00:02,500\r\n八昌 & me",
            '{"events":[{"tStartMs":1100,"dDurationMs":1400,"segs":[{"utf8":"八昌 & me"}]}]}',
            '<transcript><text start="1.1" dur="1.4">八昌 &amp; me</text></transcript>',
            '<timedtext><body><p t="1100" d="1400"><s>八昌 &amp; me</s></p></body></timedtext>',
        ]:
            self.assertEqual(
                parse_captions(text), [dict(text="八昌 & me", start_ms=1100, end_ms=2500)]
            )

    def test_invalid(self):
        for text in [
            "",
            "<html>verify</html>",
            "01:00.000 --> 00:00.000\nx",
            "<!DOCTYPE test><transcript/>",
            '{"events":[{"segs":[{}]}]}',
        ]:
            with self.assertRaises(ValueError):
                parse_captions(text)

    def test_language_priority(self):
        tracks = [
            dict(language="spa-ES", kind="MT", url="u"),
            dict(language="es-MX", kind="ASR", url="v"),
        ]
        self.assertEqual(select_track(tracks, "es")["url"], "v")
        self.assertIsNone(select_track(tracks, "ja"))


class Extraction(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.index = self.root / "my archive.sqlite"
        self.html = self.root / "post.html"
        item = {
            "id": "1234",
            "desc": TEXT,
            "author": {"uniqueId": "demo"},
            "statsV2": {"collectCount": "0", "playCount": "900"},
            "stickersOnItem": [{"stickerText": ["Daimarudo"]}],
        }
        data = {"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": item}}}}
        self.html.write_text(
            '<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__">' + json.dumps(data) + "</script>"
        )

    def test_local_cli_and_offline_archive(self):
        cmd = [sys.executable, "-I", "-B", str(ROOT / "pirgano_social.py")]
        env = dict(os.environ, PIRGANO_BIN="/never/call/this")

        def run(*args):
            return json.loads(subprocess.check_output([*cmd, *args], env=env))

        doc = run(URL, "--html", self.html, "--index", self.index)
        self.assertEqual(run("--get", URL, "--index", self.index), doc)
        self.assertEqual(doc["description"], TEXT)
        self.assertEqual(doc["metrics"]["saves"], 0)
        self.assertEqual(doc["stickers"], ["Daimarudo"])
        self.assertEqual(self.index.stat().st_mode & 0o077, 0)
        for word in ["八昌", "Daimarudo", "Final"]:
            hit = run("--index", self.index, "--search", word)["results"][0]
            self.assertIn(word, hit["text"])
            self.assertEqual(hit["source"], URL)
            self.assertEqual(
                hit["evidence"]["sha256"], hashlib.sha256(hit["text"].encode()).hexdigest()
            )
        doc["description"] = "Updated post"
        doc["evidence"] = [ref for ref, _ in evidence.references(doc)]
        evidence.save(self.index, doc)
        self.assertFalse(evidence.lookup(self.index, "Final"))

    def test_comment_author_and_offsets(self):
        doc = {
            "author": "creator",
            "description": TEXT,
            "comments": [{"text": "correction", "author": "reader", "id": "2", "parent_id": "1"}],
        }
        refs = list(evidence.references(doc))
        self.assertEqual("".join(t for _, t in refs[:-1]), TEXT)
        self.assertEqual(refs[-1][0]["author"], "reader")
        self.assertEqual(refs[-1][0]["parent_id"], "1")
        for r, text in refs[:-1]:
            self.assertEqual(TEXT[r["start"] : r["end"]], text)

    def test_signed_tracks_not_returned_or_persisted(self):
        track = dict(url="https://v1.tiktokcdn.com/test.vtt?key=SECRET", language="es", kind="ASR")
        post = {"tracks": [track], "description": "hello", "warnings": []}
        responses = [(URL, "public post"), (URL, "00:01.100 --> 00:02.500\nHi")]
        with patch("social_pages.parse_page", return_value=post), patch.object(
            cli, "public_source", side_effect=responses
        ), patch.object(sys, "argv", ["extract", URL, "--subtitles", "--index", str(self.index)]):
            doc = cli.main()
        self.assertEqual(doc["subtitles"][0]["start_ms"], 1100)
        self.assertNotIn("SECRET", json.dumps(doc))
        self.assertNotIn(b"SECRET", self.index.read_bytes())

    def test_no_model_download(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(subprocess, "run") as spawn:
            with self.assertRaises(ValueError):
                adapters.transcribe("file.wav")
            with self.assertRaises(ValueError):
                adapters.ocr("image.png")
            spawn.assert_not_called()

    def test_local_runner_contracts(self):
        def simulate(args, **opts):
            if "-osrt" in args:
                Path(args[args.index("-of") + 1] + ".srt").write_text(
                    "1\n00:00:00,000 --> 00:00:01,000\nVoice"
                )
                return
            raise AssertionError("unexpected tool invocation")

        with patch.object(adapters, "executable", side_effect=lambda name: name), patch.dict(
            os.environ, PIRGANO_WHISPER_MODEL=str(self.html)
        ), patch.object(subprocess, "run", side_effect=simulate):
            self.assertEqual(adapters.transcribe("file.wav")[0]["text"], "Voice")
        with patch("local_ocr.load") as load:
            load.return_value.predict.return_value = [
                {
                    "rec_texts": ["sign"],
                    "rec_scores": [0.97],
                    "rec_polys": [[[0, 0], [1, 0], [1, 1], [0, 1]]],
                }
            ]
            self.assertEqual(adapters.ocr(self.html)[0]["confidence"], 0.97)

    def test_correct_comment_export_and_no_voice_when_captions_exist(self):
        comments = self.root / "comments.json"
        comments.write_text(
            json.dumps(
                {
                    "source": URL,
                    "comments": [
                        {
                            "id": "1",
                            "author": "Ana",
                            "text": "First",
                            "replies": [{"id": "2", "text": "second"}],
                        }
                    ],
                }
            )
        )
        captions = self.root / "captions.vtt"
        captions.write_text("WEBVTT\n\n00:01.100 --> 00:02.500\nHi")
        with patch.object(
            sys,
            "argv",
            [
                "extract",
                URL,
                "--html",
                str(self.html),
                "--comments-file",
                str(comments),
                "--captions",
                str(captions),
                "--media",
                str(self.html),
                "--transcribe",
            ],
        ), patch.object(cli, "public_source") as fetch, patch.object(
            adapters, "transcribe"
        ) as transcribe:
            doc = cli.main()
            fetch.assert_not_called()
            transcribe.assert_not_called()
            self.assertEqual(doc["comments"][1]["parent_id"], "1")
            self.assertEqual(doc["comments"][0]["author"], "Ana")
            self.assertEqual(doc["subtitles"][0]["text"], "Hi")
            comments.write_text('{"source":"https://wrong.invalid","comments":[]}')
            with self.assertRaises(ValueError):
                cli.main()
