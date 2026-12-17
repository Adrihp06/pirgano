"""Use the real CLI and FFmpeg with an offline stand-in for the public transport."""

import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import quote


sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
import adapters
import media_pipeline as pipe
import pirgano_social as cli
from social_pages import parse_page

ROOT = Path(__file__).resolve().parent / "reference"
URL = "https://www.tiktok.com/@demo/video/1234"
LINK = "https://v16-webapp-prime.tiktok.com/key/video/tos/a/?token=PRIVATE"


def page(**override):
    post = dict(
        id="1234", author="demo", desc="広島 · Hiroshima", video=dict(playAddr=LINK, duration=3)
    )
    post.update(override)
    return '<script id="SIGI_STATE">' + json.dumps({"itemStruct": post}) + "</script>"


def handoff():
    media = {}
    doc = parse_page(URL, page(), media=media)
    doc.update(source=URL, captured_at="2026-01-01T00:00:00Z")
    return pipe.handoff(doc, media)


def stdin(data, pick=None):
    return pipe.read_input(io.BytesIO(json.dumps(data).encode()), pick)


class Contract(unittest.TestCase):
    def test_select_search_result(self):
        rows = {"results": [{"url": "https://example.com"}, {"url": URL}]}
        self.assertEqual(stdin(rows, 2), (URL, None, {}))
        self.assertEqual(stdin({"url": URL}), (URL, None, {}))
        for bad in (0, -1, 3):
            with self.assertRaises(ValueError):
                stdin(rows, bad)

    def test_protect_source_and_identity(self):
        for url in (
            "http://v1.tiktokcdn.com/video/x",
            "https://127.0.0.1/video/a",
            "https://v1.tiktokcdn.com.evil/video/a",
            "https://user@v1.tiktokcdn.com/video/a",
        ):
            with self.assertRaises(ValueError):
                stdin(dict(handoff(), media_url=url))
        for change in (
            {"author": "@other"},
            {"post_id": "3"},
            {"description": LINK},
            {"comments": [{}]},
            {"subtitles": [{"text": "bad"}]},
            {"metrics": {"views": float("inf")}},
            {"tracks": [{"url": LINK}]},
        ):
            obj = handoff()
            obj["post"].update(change)
            with self.assertRaises(ValueError):
                stdin(obj)
        media = {}
        parse_page(URL, page(privateItem=True), media=media)
        self.assertFalse(media)
        with self.assertRaises(ValueError):
            parse_page(URL, page(id="4321"), media=media)
        self.assertFalse(media)

    def test_encoded_playback_links_cannot_be_archived(self):
        link = LINK + "&expires=999"
        for value in (
            link.replace("&", "&amp;"),
            quote(link, safe=""),
            quote(quote(link, safe=""), safe=""),
            link.replace(".", "&#46;"),
            link.replace("v16-webapp-prime.tiktok.com", "V1.TIKTOKCDN-US.COM"),
        ):
            msg = dict(handoff(), media_url=link)
            msg["post"]["comments"] = [{"text": "embedded " + value}]
            with self.assertRaisesRegex(ValueError, "temporary media URL"):
                stdin(msg)
        pipe.check_public_fields({"description": "100% &amp; more " + URL})

    def test_no_fetch_for_subtitles_or_unavailable_media(self):
        obj = handoff()
        obj["post"]["subtitles"] = [dict(text="hello", start_ms=0, end_ms=2300)]
        with patch.object(pipe, "decode") as decoder, patch.object(cli, "public_source") as request:
            with patch.object(sys, "argv", ["extract", "-", "--transcribe"]), patch.object(
                pipe, "read_input", return_value=stdin(obj)
            ):
                self.assertEqual(cli.main()["branches"], {"transcript": "subtitles"})
            with patch.object(sys, "argv", ["extract", "-", "--ocr"]), patch.object(
                pipe, "read_input", return_value=stdin(dict(obj, media_url=None))
            ):
                self.assertEqual(cli.main()["branches"], {"ocr": "unavailable"})
            decoder.assert_not_called()
            request.assert_not_called()


@unittest.skipUnless(shutil.which("ffmpeg"), "FFmpeg needed for stream tests")
class Pipeline(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.fake = self.work / "transport"
        self.fake.write_text(f"""#!{sys.executable}
import sys,json
from pathlib import Path
work=Path(__file__).parent
assert sys.argv[1:]==["social-source"]
req=json.load(sys.stdin)
assert req["url"]=={URL!r}
with (work/"calls").open("a") as out:
    print("media" if req.get("media") else "page",file=out)
if req.get("media"):
    assert req["media"]=={LINK!r}
    if (work/"denied").exists():
        print('HTTP 403 '+req["media"],file=sys.stderr)
        sys.exit(1)
    try:
        sys.stdout.buffer.write((work/"fixture").read_bytes())
        if (work/"tail").exists():
            for _ in range(64):
                sys.stdout.buffer.write(bytes(65536))
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        (work/"closed").touch()
        print("decoder closed the media pipe",file=sys.stderr)
        sys.exit(1)
    if (work/"interrupted").exists():
        print("connection reset",file=sys.stderr)
        sys.exit(1)
else:
    print(json.dumps(dict(url=req["url"],body={page()!r})))
""")
        self.fake.chmod(0o700)
        env = patch.dict(
            os.environ,
            {
                "PIRGANO_BIN": str(self.fake),
                "PIRGANO_TINYASR_DIR": "",
                "PIRGANO_OCR_DET": "",
                "TMPDIR": str(self.work),
            },
        )
        env.start()
        self.addCleanup(env.stop)

    def generate(self, audio=True):
        cmd = [
            "ffmpeg",
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=480x320:rate=8:duration=3",
        ]
        if audio:
            cmd += ["-f", "lavfi", "-i", "sine=frequency=600:duration=3", "-c:a", "aac"]
        subprocess.run(
            [
                *cmd,
                "-c:v",
                "mpeg4",
                "-threads",
                "1",
                "-movflags",
                "faststart",
                "-f",
                "mp4",
                str(self.work / "fixture"),
            ],
            check=True,
            timeout=20,
        )

    def run_cli(self, *args, data=None):
        proc = subprocess.run(
            [sys.executable, "-I", "-B", str(ROOT / "pirgano_social.py"), *args],
            input=json.dumps(data).encode(),
            capture_output=True,
            timeout=30,
        )
        self.assertNotIn(b"PRIVATE", proc.stderr)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return json.loads(proc.stdout)

    def test_search_resolve_stream_archive(self):
        self.generate()
        msg = self.run_cli(
            "-", "--pick", "2", "--resolve", "--comments", data={"results": [{}, {"url": URL}]}
        )
        self.assertEqual(msg["media_url"], LINK)
        self.assertNotIn("PRIVATE", json.dumps(msg["post"]))
        db = self.work / "db"
        doc = self.run_cli(
            "-",
            "--transcribe",
            "--ocr",
            "--frames",
            self.work / "selected",
            "--index",
            db,
            data=msg,
        )
        self.assertEqual(
            doc["branches"],
            {"frames": "ok", "ocr": "failed", "transcript": "failed"},
            doc["warnings"],
        )
        self.assertTrue(Path(doc["frames"][0]["path"]).is_file())
        self.assertEqual(doc["origin"], "pipeline")
        self.assertNotIn("PRIVATE", json.dumps(doc))
        self.assertNotIn(b"PRIVATE", db.read_bytes())
        self.assertEqual((self.work / "calls").read_text().splitlines(), ["page", "media"])
        self.assertFalse(list(self.work.glob("pirgano-pipe-*")))

    def test_single_stream_both_models(self):
        self.generate()

        def voice(wav, language, engine):
            self.assertEqual(wav.read_bytes()[:4], b"RIFF")
            return [{"text": "spoken", "start_ms": 0, "end_ms": 350}]

        with patch.object(sys, "argv", ["extract", URL, "--transcribe", "--ocr"]), patch.object(
            adapters, "transcribe", side_effect=voice
        ), patch.object(adapters, "ocr", return_value=[{"text": "sign"}]):
            doc = cli.main()
        self.assertEqual(doc["branches"], {"ocr": "ok", "transcript": "ok"}, doc["warnings"])
        self.assertEqual(
            {r.get("method") for r in doc["evidence"]}, {None, "local_ocr", "local_asr"}
        )
        self.assertEqual((self.work / "calls").read_text().splitlines(), ["page", "media"])
        self.assertNotIn("PRIVATE", json.dumps(doc))

    def test_audio_only_does_not_require_video(self):
        subprocess.run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=600:duration=1",
                "-c:a",
                "aac",
                "-movflags",
                "faststart",
                "-f",
                "mp4",
                str(self.work / "fixture"),
            ],
            check=True,
            timeout=20,
        )
        with patch.object(sys, "argv", ["extract", URL, "--ocr", "--transcribe"]), patch.object(
            adapters, "transcribe", return_value=[dict(text="spoken", start_ms=0, end_ms=500)]
        ) as voice:
            doc = cli.main()
        voice.assert_called_once()
        self.assertEqual(doc["branches"], {"transcript": "ok", "ocr": "empty"}, doc["warnings"])
        self.assertEqual(doc["transcript"][0]["text"], "spoken")

    def test_audio_write_failure_is_not_an_absent_track(self):
        self.generate()
        commands = pipe.decoder(3, 6, True)
        commands["audio"][-1] = "nonexistent/audio.wav"
        with patch.object(pipe, "decoder", return_value=commands), patch.object(
            sys, "argv", ["extract", URL, "--transcribe", "--frames", str(self.work / "selected")]
        ):
            doc = cli.main()
        self.assertEqual(doc["branches"], {"frames": "ok", "transcript": "failed"}, doc["warnings"])
        self.assertIn("Audio decoding failed.", doc["warnings"])

    def test_video_decoder_failure_keeps_transcript(self):
        self.generate()
        commands = pipe.decoder(3, 6, True)
        commands["video"][-2] = "missing_codec"
        with patch.object(pipe, "decoder", return_value=commands), patch.object(
            sys, "argv", ["extract", URL, "--transcribe", "--ocr"]
        ), patch.object(
            adapters, "transcribe", return_value=[dict(text="spoken", start_ms=0, end_ms=500)]
        ):
            doc = cli.main()
        self.assertEqual(doc["branches"], {"ocr": "failed", "transcript": "ok"}, doc["warnings"])
        self.assertNotIn("public source failed", str(doc["warnings"]))
        self.assertEqual((self.work / "calls").read_text().splitlines(), ["page", "media"])

    def test_early_pipe_close_preserves_completed_samples(self):
        self.generate()
        (self.work / "tail").touch()
        doc = self.run_cli(URL, "--frames", self.work / "selected")
        self.assertTrue((self.work / "closed").exists())
        self.assertEqual(doc["branches"], {"frames": "ok"}, doc["warnings"])
        self.assertNotIn("public source failed", str(doc["warnings"]))

    def test_transport_failure_with_partial_data_is_not_success(self):
        self.generate()
        (self.work / "interrupted").touch()
        doc = self.run_cli(URL, "--frames", self.work / "selected")
        self.assertEqual(doc["branches"], {"frames": "unavailable"}, doc["warnings"])
        self.assertIn("public source failed", str(doc["warnings"]))
        self.assertFalse((self.work / "selected").exists())

    def test_no_audio(self):
        self.generate(False)
        doc = self.run_cli(URL, "--transcribe", "--frames", self.work / "selected")
        self.assertEqual(doc["branches"], {"frames": "ok", "transcript": "empty"}, doc["warnings"])

    def test_independent_consumers(self):
        self.generate()
        msg = self.run_cli(URL, "--resolve")
        metadata = self.run_cli("-", data=msg)
        self.assertNotIn("branches", metadata)
        self.assertNotIn("PRIVATE", json.dumps(metadata))
        self.assertEqual((self.work / "calls").read_text().splitlines(), ["page"])
        frames = self.run_cli("-", "--frames", self.work / "selected", data=msg)
        self.assertEqual(frames["branches"], {"frames": "ok"}, frames["warnings"])
        audio = self.run_cli("-", "--transcribe", data=msg)
        self.assertEqual(audio["branches"], {"transcript": "failed"}, audio["warnings"])
        self.assertIn("local speech model", str(audio["warnings"]))
        self.assertEqual((self.work / "calls").read_text().splitlines(), ["page", "media", "media"])

    def test_access_denied_preserves_post(self):
        (self.work / "denied").touch()
        doc = self.run_cli(URL, "--transcribe", "--ocr")
        self.assertEqual(doc["branches"], {"transcript": "unavailable", "ocr": "unavailable"})
        self.assertIn("Hiroshima", doc["description"])
        self.assertNotIn("PRIVATE", json.dumps(doc))
        self.assertIn("403", str(doc["warnings"]))
