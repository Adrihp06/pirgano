import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
from captions import parse_captions, select_track
import evidence
import adapters
import local_ocr
import pirgano_social as cli

ROOT = Path(__file__).resolve().parent / "reference"
URL = "https://www.tiktok.com/@demo/video/1234"
TEXT = "旅" * 202 + " 📍八昌\nFirst stop. " + "x " * 920 + "Final stop."


class Captions(unittest.TestCase):
    def test_formats(self):
        for text in [
            "WEBVTT\n\n1\n00:01.100 --> 00:02.500 align:start\n<b>八昌</b> &amp; me",
            "1\r\n00:00:01,100 --> 00:00:02,500\r\n八昌 & me",
            '{"events":[{"tStartMs":1100,"dDurationMs":1400,"segs":[{"utf8":"八昌 & me"}]}]}',
            '{"utterances":[{"start_time":1100,"end_time":2500,"text":"八昌 & me","words":null}]}',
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
            '{"utterances":[{"start_time":1,"end_time":1,"text":"bad"}]}',
            '{"utterances":[{"start_time":false,"end_time":2,"text":"bad"}]}',
            '{"utterances":[{"start_time":2,"end_time":5,"text":null}]}',
            '{"utterances":{}}',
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

    def test_search_phrase_near_passage_boundary(self):
        phrase = "Coastal Museum of Natural History"
        text = "旅" * 550 + "。 " + "x" * 36 + " " + phrase + " " + "y" * 500
        doc = dict(source=URL, origin="pipeline", captured_at="2026-01-10", description=text)
        pairs = list(evidence.references(doc))
        self.assertEqual("".join(chunk for _, chunk in pairs), text)
        self.assertTrue(all(len(chunk) <= 600 for _, chunk in pairs))
        doc["evidence"] = [ref for ref, _ in pairs]
        evidence.save(self.index, doc)
        hit = evidence.lookup(self.index, phrase)[0]
        self.assertIn(phrase, hit["text"])
        ref = hit["evidence"]
        self.assertEqual(hit["text"], text[ref["start"] : ref["end"]])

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

    def test_denied_subtitles_keep_post_without_leaking_signed_url(self):
        track = "https://v1.tiktokcdn.com/test.vtt?key=SECRET"
        item = {
            "id": "1234",
            "author": "demo",
            "desc": TEXT,
            "statsV2": {"commentCount": "4", "playCount": "invalid"},
            "stats": {"playCount": 13},
            "video": {"subtitleInfos": [{"Url": track, "LanguageCodeName": "eng-US"}]},
        }
        html = '<script id="SIGI_STATE">' + json.dumps({"ItemModule": {"1234": item}}) + "</script>"
        page = json.dumps({"url": URL, "body": html}).encode()
        calls = [
            subprocess.CompletedProcess([], 0, stdout=page),
            subprocess.CompletedProcess([], 1, stderr=f"HTTP 403 Forbidden {track}".encode()),
        ]
        with patch.object(subprocess, "run", side_effect=calls), patch.object(
            sys, "argv", ["extract", URL, "--comments", "--subtitles"]
        ):
            doc = cli.main()
        self.assertEqual(doc["description"], TEXT)
        self.assertEqual(doc["metrics"], {"comments": 4, "views": 13})
        self.assertEqual(doc["comments"], [])
        self.assertNotIn("SECRET", json.dumps(doc))
        self.assertIn("HTTP 403", doc["warnings"][0])
        self.assertIn("no embedded comments", doc["warnings"][1])

    def test_policy_lookup_error_is_distinct_from_track_access(self):
        track = "https://v1.tiktokcdn.com/test.vtt?key=SECRET"
        failure = subprocess.CompletedProcess(
            [], 1, stderr=f"robots.txt unavailable: HTTP 403 Forbidden {track}".encode()
        )
        with patch.object(subprocess, "run", return_value=failure), self.assertRaises(
            ValueError
        ) as exc:
            cli.public_source(URL, track)
        self.assertEqual(
            str(exc.exception), "public source failed (robots.txt unavailable, HTTP 403)"
        )

    def test_list_models_offline(self):
        with patch.object(sys, "argv", ["extract", "--list-models", "--json"]), patch.dict(
            os.environ, {}, clear=True
        ), patch.object(subprocess, "run") as spawn, patch("local_ocr.load") as load:
            data = cli.main()
            self.assertEqual(data["speech"]["default"], adapters.voice_engine())
            self.assertEqual(set(adapters.SPEECH_ENGINES), {"tinyasr", "whisper.cpp"})
            models = data["speech"]["tinyasr"]
            self.assertTrue(set(models["tested_groups"]) <= set(models["groups"]))
            self.assertIn("ggml-base-q5_1.bin", data["speech"]["whisper.cpp"]["tested_files"])
            self.assertEqual(data["ocr"]["recommended"], "small")
            self.assertFalse(data["ocr"]["variants"]["tiny"]["japanese"])
            self.assertTrue(data["ocr"]["variants"]["small"]["japanese"])
            self.assertEqual(set(data["ocr"]["variants"]), set(local_ocr.VARIANTS))
            for entry in data["ocr"]["variants"].values():
                for role in ("det", "rec"):
                    self.assertRegex(entry[role], r"/tree/[a-f0-9]{40}$")
                    self.assertRegex(entry["onnx_sha256"][role], r"^[a-f0-9]{64}$")
            spawn.assert_not_called()
            load.assert_not_called()

    def test_model_flags_require_correct_mode(self):
        for flags in (["--list-models", URL], ["--speech-engine", "tinyasr", "--media", "x"]):
            with patch.object(sys, "argv", ["extract", *flags]), patch(
                "sys.stderr"
            ), self.assertRaises(SystemExit) as exc:
                cli.main()
            self.assertEqual(exc.exception.code, 2)

    def test_ocr_selects_local_pair_before_loading_runtime(self):
        config = {}
        for role in ("det", "rec"):
            directory = self.root / role
            directory.mkdir()
            (directory / "inference.onnx").touch()
            config["PIRGANO_OCR_" + role.upper()] = str(directory)

        def metadata(role, name):
            (self.root / role / "inference.yml").write_text(
                f"Global:\n  model_name: {name}\nHpi:\n"
            )

        runtime = Mock()
        self.addCleanup(local_ocr._load.cache_clear)
        with patch.dict(os.environ, config), patch.dict(
            sys.modules, paddleocr=runtime, onnxruntime=Mock()
        ), patch.object(local_ocr.metadata, "version", return_value="3.8.0"):
            for variant in ("tiny", "small", "medium"):
                for role in ("det", "rec"):
                    metadata(role, f"PP-OCRv6_{variant}_{role}")
                local_ocr.load()
                local_ocr.load()
                opts = runtime.PaddleOCR.call_args.kwargs
                self.assertEqual(opts["text_detection_model_name"], f"PP-OCRv6_{variant}_det")
                self.assertEqual(opts["text_recognition_model_name"], f"PP-OCRv6_{variant}_rec")
                self.assertEqual(opts["engine"], "onnxruntime")
                self.assertEqual(opts["engine_config"]["intra_op_num_threads"], 1)
                self.assertEqual(opts["engine_config"]["inter_op_num_threads"], 1)
                self.assertEqual(opts["engine_config"]["execution_mode"], "sequential")
                self.assertFalse(opts["engine_config"]["enable_cpu_mem_arena"])
                self.assertEqual(opts["text_detection_model_dir"], config["PIRGANO_OCR_DET"])
                self.assertEqual(opts["text_recognition_model_dir"], config["PIRGANO_OCR_REC"])
                self.assertFalse(opts["use_doc_orientation_classify"])
                self.assertFalse(opts["use_doc_unwarping"])
                self.assertFalse(opts["use_textline_orientation"])
            for invalid in ("PP-OCRv6_small_rec", "PP-OCRv6_medium_det", "unknown"):
                metadata("rec", invalid)
                with self.assertRaises(local_ocr.ModelConfigError):
                    adapters.ocr(self.html)
            self.assertEqual(runtime.PaddleOCR.call_count, 3)

    def test_ocr_runtime_preflight(self):
        with patch.object(local_ocr.metadata, "version", return_value="3.6.1"):
            with self.assertRaisesRegex(local_ocr.ModelConfigError, "paddleocr 3.6.1"):
                local_ocr.runtime()
        with patch.object(local_ocr.metadata, "version", return_value="3.8.0"), patch.dict(
            sys.modules, onnxruntime=None
        ):
            with self.assertRaisesRegex(local_ocr.ModelConfigError, "python3 -I"):
                local_ocr.runtime()

    def test_local_runner_contracts(self):
        def simulate(args, **opts):
            if "-osrt" in args:
                Path(args[args.index("-of") + 1] + ".srt").write_text(
                    "1\n00:00:00,000 --> 00:00:01,000\nVoice"
                )
                return
            raise AssertionError("unexpected tool invocation")

        with patch.object(adapters, "executable", side_effect=lambda name: name), patch.dict(
            os.environ, {"PIRGANO_WHISPER_MODEL": str(self.html)}, clear=True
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

    def test_tinyasr_requires_local_files_and_never_switches_engines(self):
        config = {"PIRGANO_TINYASR_DIR": str(self.root), "PIRGANO_WHISPER_MODEL": str(self.html)}
        with patch.dict(os.environ, config), patch.object(subprocess, "run") as spawn:
            with self.assertRaisesRegex(ValueError, "Missing tinyasr"):
                adapters.transcribe(self.html)
            with patch.dict(os.environ, PIRGANO_TINYASR_DIR="relative"):
                with self.assertRaisesRegex(ValueError, "absolute"):
                    adapters.transcribe(self.html)
            with self.assertRaisesRegex(ValueError, "language code"):
                adapters.transcribe(self.html, "--other")
            spawn.assert_not_called()
            for name in ("tinylid.bin", "silero_vad.onnx", "ja.tzf"):
                (self.root / name).touch()
            spawn.return_value.returncode = 1
            with patch.object(adapters, "executable", return_value="/test/tinyasr-srt"):
                with self.assertRaisesRegex(ValueError, "tinyasr-srt failed"):
                    adapters.transcribe(self.html)
            spawn.assert_called_once()

    def test_tinyasr_srt_contract_and_silence(self):
        for name in ("silero_vad.onnx", "ja.tzf"):
            (self.root / name).touch()

        def simulate(args, **opts):
            self.assertEqual(args, ["tinyasr-srt", str(self.root), str(self.html.resolve()), "ja"])
            self.assertEqual(opts["timeout"], 300)
            opts["stdout"].write("1\n00:00:02,100 --> 00:00:03,000\n東京駅\n".encode())
            return subprocess.CompletedProcess(args, 0)

        with patch.dict(os.environ, PIRGANO_TINYASR_DIR=str(self.root)), patch.object(
            adapters, "executable", side_effect=lambda name: name
        ):
            with patch.object(subprocess, "run", side_effect=simulate):
                result = adapters.transcribe(self.html, "ja")
                self.assertEqual(result, [dict(start_ms=2100, end_ms=3000, text="東京駅")])
            with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)):
                self.assertEqual(adapters.transcribe(self.html, "ja"), [])

    def test_transcript_engine_in_evidence(self):
        def analyse(*args, **kwargs):
            return dict(transcript=kwargs["transcribe"]("voice.wav"), warnings=[])

        with patch.object(
            sys,
            "argv",
            ["extract", "--media", str(self.html), "--transcribe", "--speech-language", "es"],
        ), patch.object(
            adapters, "transcribe", return_value=[dict(start_ms=0, end_ms=2000, text="Madrid")]
        ) as speech, patch("social_media.analyse_media", side_effect=analyse), patch.dict(
            os.environ, PIRGANO_TINYASR_DIR=str(self.root)
        ):
            doc = cli.main()
            speech.assert_called_once_with("voice.wav", "es", "tinyasr")
            self.assertEqual(doc["transcript_source"]["requested_language"], "es")
            self.assertEqual(doc["evidence"][0]["engine"], "tinyasr")
            self.assertEqual(doc["evidence"][0]["source"], self.html.resolve().as_uri())
            sys.argv.extend(["--speech-engine", "whisper.cpp"])
            doc = cli.main()
            speech.assert_called_with("voice.wav", "es", "whisper.cpp")
            self.assertEqual(doc["evidence"][0]["engine"], "whisper.cpp")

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
