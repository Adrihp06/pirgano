"""Public page fixtures and bounded, offline CLI chains."""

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

from instagram_fixtures import AUDIO, IGVIDEO, polaris, relay

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
import adapters
import media_pipeline
import pirgano_social as cli
import resources
from social_pages import parse_page

YT = "https://www.youtube.com/watch?v=0123456789A"
IG = "https://www.instagram.com/reel/Demo/"
CLIP = "https://rr1.googlevideo.com/videoplayback?token=PRIVATE"
PHOTO = "https://i.ytimg.com/vi/0123456789A/hqdefault.jpg?token=PRIVATE"
IGPHOTO = "https://scontent.cdninstagram.com/pic.jpg?token=PRIVATE"


def youtube(combined=True, status="OK"):
    player = dict(
        videoDetails=dict(
            videoId="0123456789A",
            lengthSeconds="4",
            title="Testing",
            author="Creator",
            shortDescription="Travel",
            thumbnail={"thumbnails": [{"url": PHOTO, "height": 120}]},
        ),
        playabilityStatus=dict(status=status, playableInEmbed=True),
        streamingData=dict(
            formats=[
                dict(url=CLIP + str(n), height=n, mimeType="video/mp4") for n in (360, 720, 1080)
            ]
            if combined
            else [],
            adaptiveFormats=[
                dict(url=CLIP + "a", mimeType="audio/webm", bitrate=120000),
                dict(url=CLIP + "v", mimeType="video/mp4", height=720),
                dict(url=CLIP + "bad", signatureCipher="secret", mimeType="audio/mp4"),
            ],
        ),
    )
    return (
        '<link rel="canonical" href="https://www.youtube.com/shorts/0123456789A"><script>var ytInitialPlayerResponse = '
        + json.dumps(player)
        + ";</script>"
    )


def instagram():
    post = dict(
        shortcode="Demo",
        owner=dict(username="Writer"),
        edge_sidecar_to_children={
            "edges": [
                {"node": dict(is_video=False, display_url=IGPHOTO)},
                {"node": dict(video_url=IGVIDEO, video_duration=3.5, is_video=True)},
            ]
        },
    )
    return (
        '<meta property="og:url" content="https://www.instagram.com/Writer/p/Demo/"><script type="application/json">'
        + json.dumps({"data": {"xdt_shortcode_media": post}})
        + "</script>"
    )


def invoke(*args):
    with patch.object(sys, "argv", ["extract", *map(str, args)]):
        return cli.main()


def resolve(url, html):
    with patch.object(cli, "public_source", return_value=(url, html)):
        return invoke(url, "--resolve")


def consume(msg, *args):
    with patch.object(sys, "stdin") as stream, patch.object(
        cli, "public_source", side_effect=AssertionError("unexpected page request")
    ):
        stream.buffer = io.BytesIO(json.dumps(msg).encode())
        return invoke("-", *args)


class Catalogue(unittest.TestCase):
    def test_sanitized_capabilities_and_choice(self):
        message = resolve(YT, youtube())
        cap = consume(message, "--capabilities")
        self.assertNotIn("PRIVATE", json.dumps(cap))
        self.assertEqual(cap["duration"], 4)
        self.assertTrue(cap["items"][0]["embeddable"])
        self.assertTrue(cap["available"]["audio"])
        entry = message["resources"][0]
        self.assertEqual(len(entry["variants"]), 6)
        self.assertEqual(
            [resources.choose(entry, "combined", q)["height"] for q in ["low", "auto", "high"]],
            [360, 720, 1080],
        )
        self.assertEqual(
            resolve(YT, youtube(status="LOGIN_REQUIRED"))["resources"][0]["variants"], []
        )

    def test_no_untrusted_handoff(self):
        for bad in [
            "https://127.0.0.1/x",
            "https://rr1.googlevideo.com.fake/videoplayback?token=x",
            IGVIDEO,
            "https://i.ytimg.com/vi/other/image.jpg",
        ]:
            msg = resolve(YT, youtube())
            msg["resources"][0]["variants"][0]["url"] = bad
            with self.assertRaises(ValueError):
                consume(msg, "--capabilities")
        msg = resolve(YT, youtube())
        msg["post"]["description"] = quote(CLIP, safe="")
        with self.assertRaises(ValueError):
            consume(msg, "--capabilities")
        msg = resolve(IG, instagram())
        with self.assertRaises(ValueError):
            consume(msg, "--item", 3, "--ocr")
        with self.assertRaises(ValueError):
            parse_page(IG, instagram().replace('"Demo"', '"demo"'), media={})

    def test_previews_and_no_video_for_audio_only(self):
        preview = f'<link rel="canonical" href="{IG}"><meta property="og:description" content="test"><meta property="og:video" content="{IGVIDEO}">'
        msg = resolve(IG, preview)
        self.assertTrue(msg["available"]["video"])
        with patch.object(media_pipeline, "decode") as decoder:
            doc = consume(msg, "--audio-only")
            self.assertEqual(doc["branches"]["transcript"], "unavailable")
            decoder.assert_not_called()

    def test_cues_skip_media(self):
        msg = resolve(YT, youtube())
        msg["post"]["subtitles"] = [
            dict(text=str(i), start_ms=i * 1000, end_ms=i * 1000 + 800) for i in range(4)
        ]
        with patch.object(media_pipeline, "decode") as decoder:
            result = consume(msg, "--start", "1", "--end", "3", "--transcribe")
            decoder.assert_not_called()
        self.assertEqual([c["text"] for c in result["subtitles"]], ["1", "2"])

    def test_default_slide_and_server_managed_playback(self):
        with patch.object(cli, "public_source", return_value=(IG, instagram())):
            msg = invoke(IG + "?img_index=2", "--resolve")
        self.assertEqual(consume(msg, "--capabilities")["default_item"], 2)
        with patch.object(
            media_pipeline, "decode", return_value={"video": "empty"}
        ) as decoder, patch.object(media_pipeline, "decoder", return_value={}):
            self.assertEqual(consume(msg, "--ocr")["media_item"], 2)
            self.assertEqual(decoder.call_args.args[1], IGVIDEO)
        html = (
            youtube(False)
            .replace(
                '"adaptiveFormats": [', '"serverAbrStreamingUrl": "PRIVATE", "adaptiveFormats": ['
            )
            .replace('"url":', '"unavailable":')
        )
        cap = consume(resolve(YT, html), "--capabilities")
        self.assertTrue(cap["items"][0]["server_abr"])
        self.assertFalse(cap["available"]["video"])
        self.assertNotIn("PRIVATE", json.dumps(cap))

    def test_independent_tracks(self):
        msg = resolve(YT, youtube(False))
        with patch.object(media_pipeline, "decoder", return_value={}), patch.object(
            media_pipeline,
            "decode",
            side_effect=[media_pipeline.SourceFailure("unavailable"), {"video": "empty"}],
        ) as decode:
            result = consume(msg, "--transcribe", "--ocr")
            self.assertEqual(result["branches"], {"transcript": "unavailable", "ocr": "empty"})
            self.assertEqual([c.args[1] for c in decode.call_args_list], [CLIP + "a", CLIP + "v"])


@unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
class Streams(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        reader = self.work / "transport"
        reader.write_text(f"""#!{sys.executable}
import json,sys,pathlib
root=pathlib.Path(__file__).parent
request=json.load(sys.stdin)
asset=request.get("thumbnail") or request["media"]
with (root/"calls").open("a") as out: print(asset,file=out)
track = {{{AUDIO!r}: "audio", {IGVIDEO!r}: "video"}}.get(asset)
file = "picture" if "thumbnail" in request else "clip"
if track and (root/track).exists():
    file = track
sys.stdout.buffer.write((root/file).read_bytes())
""")
        reader.chmod(0o700)
        env = patch.dict(os.environ, PIRGANO_BIN=str(reader))
        env.start()
        self.addCleanup(env.stop)
        cmd = [
            "ffmpeg",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=8:duration=4",
        ]
        subprocess.run(
            [
                *cmd,
                "-frames:v",
                "1",
                "-c:v",
                "png",
                "-threads",
                "1",
                "-f",
                "image2",
                self.work / "picture",
            ],
            check=True,
            timeout=15,
        )
        subprocess.run(
            [
                *cmd,
                "-f",
                "lavfi",
                "-i",
                "sine=duration=4",
                "-threads",
                "1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-movflags",
                "faststart",
                "-f",
                "mp4",
                self.work / "clip",
            ],
            check=True,
            timeout=20,
        )

    def test_thumbnail_and_carousel(self):
        msg = resolve(IG, instagram())
        db = self.work / "archive"
        with patch.object(adapters, "ocr", return_value=[{"text": "sign"}]):
            image = consume(msg, "--item", 1, "--ocr", "--index", db)
            video = consume(msg, "--item", 2, "--frames", self.work, "--index", db)
        self.assertEqual((self.work / "calls").read_text().splitlines(), [IGPHOTO, IGVIDEO])
        self.assertEqual(image["evidence"][0]["thumbnail_sha256"], image["thumbnail"]["sha256"])
        self.assertNotIn("start_ms", image["evidence"][0])
        self.assertEqual(video["branches"]["frames"], "ok")
        self.assertEqual(invoke("--get", IG, "--index", db)["media_item"], 1)
        self.assertEqual(invoke("--get", video["archive_key"], "--index", db)["media_item"], 2)
        self.assertNotIn(b"PRIVATE", db.read_bytes())

    def test_instagram_audio_and_video_tracks(self):
        # A combined fixture could hide swapped tracks or an unintended audio fallback.
        for kind, stream in (("audio", "0:a:0"), ("video", "0:v:0")):
            subprocess.run(
                [
                    "ffmpeg",
                    "-v",
                    "error",
                    "-i",
                    self.work / "clip",
                    "-map",
                    stream,
                    "-c",
                    "copy",
                    "-movflags",
                    "faststart",
                    "-f",
                    "mp4",
                    self.work / kind,
                ],
                check=True,
                timeout=15,
            )
        msg = resolve(IG, relay(polaris()))
        with patch.object(
            adapters, "transcribe", return_value=[dict(text="voice", start_ms=0, end_ms=900)]
        ):
            audio = consume(msg, "--audio-only")
            self.assertEqual((self.work / "calls").read_text().splitlines(), [AUDIO])
            result = consume(msg, "--transcribe", "--frames", self.work)
        self.assertEqual(audio["branches"], {"transcript": "ok"})
        self.assertEqual(result["branches"], {"frames": "ok", "transcript": "ok"})
        self.assertEqual((self.work / "calls").read_text().splitlines(), [AUDIO, AUDIO, IGVIDEO])
        self.assertNotIn("PRIVATE", json.dumps(result))

    def test_interval_and_audio(self):
        def voice(wav, language, engine):
            self.assertLess(abs(Path(wav).stat().st_size - 64000), 1024)
            return [dict(text="voice", start_ms=50, end_ms=400)]

        msg = resolve(YT, youtube())
        with patch.object(adapters, "transcribe", side_effect=voice):
            doc = consume(msg, "--start", 1, "--end", 3, "--transcribe", "--frames", self.work)
            audio = consume(msg, "--start", 1, "--end", 3, "--audio-only")
        self.assertEqual((self.work / "calls").read_text().splitlines(), [CLIP + "720", CLIP + "a"])
        self.assertEqual(doc["branches"], {"frames": "ok", "transcript": "ok"})
        self.assertTrue(doc["frames"] and all(1000 <= x["start_ms"] < 3000 for x in doc["frames"]))
        self.assertEqual(
            next(r["start_ms"] for r in audio["evidence"] if r["pointer"] == "/transcript/0/text"),
            1050,
        )
        self.assertNotIn("PRIVATE", json.dumps(doc))
