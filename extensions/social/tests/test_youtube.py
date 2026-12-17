"""YouTube watch/Shorts extraction without browser, model or external requests."""

import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from test_resources import YT, consume, invoke, resolve, youtube
import browser_capture
import media_pipeline
import pirgano_social as cli
from social_pages import parse_page
from youtube_data import exact_count

SHORT = "https://www.youtube.com/shorts/0123456789A"


def sabr():
    return (
        youtube(False)
        .replace('"adaptiveFormats": [', '"serverAbrStreamingUrl": "PRIVATE", "adaptiveFormats": [')
        .replace('"url":', '"unavailable":')
    )


def watch(vid="0123456789A"):
    button = {"title": "1.2K", "accessibilityText": "like this video along with 1,234 other people"}
    for key in reversed(
        "segmentedLikeDislikeButtonViewModel likeButtonViewModel likeButtonViewModel toggleButtonViewModel toggleButtonViewModel defaultButtonViewModel buttonViewModel".split()
    ):
        button = {key: button}
    primary = {
        "videoPrimaryInfoRenderer": {
            "videoActions": {"menuRenderer": {"topLevelButtons": [button]}}
        }
    }
    detail = {
        "videoSecondaryInfoRenderer": {"attributedDescription": {"content": "Travel in Japan"}}
    }

    def view(cid):
        return {"commentViewModel": {"commentId": cid, "commentKey": "key" + cid}}

    section = {
        "itemSectionRenderer": {
            "header": {
                "commentsHeaderRenderer": {
                    "countText": {"runs": [{"text": "3"}, {"text": " comments"}]}
                }
            },
            "contents": [
                {
                    "commentThreadRenderer": {
                        "commentViewModel": view("a"),
                        "replies": {
                            "commentRepliesRenderer": {
                                "contents": [view("b"), view("a"), view("bad")]
                            }
                        },
                    }
                }
            ],
        }
    }
    initial = {
        "currentVideoEndpoint": {"watchEndpoint": {"videoId": vid}},
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {"results": {"contents": [primary, detail, section]}},
                "secondaryResults": {
                    "commentRenderer": {
                        "commentId": "other",
                        "contentText": {"simpleText": "ignore"},
                    }
                },
            }
        },
        "frameworkUpdates": {
            "entityBatchUpdate": {
                "mutations": [
                    {
                        "entityKey": "key" + cid,
                        "payload": {
                            "commentEntityPayload": {
                                "properties": {
                                    "commentId": cid if cid != "bad" else "wrong",
                                    "content": {"content": "Text " + cid},
                                },
                                "author": {"displayName": "User " + cid},
                            }
                        },
                    }
                    for cid in ("a", "b", "bad", "unrelated")
                ]
            }
        },
    }
    return sabr() + "<script>var ytInitialData = " + json.dumps(initial) + ";</script>"


class YouTube(unittest.TestCase):
    def test_watch_panel_and_thread_scope(self):
        doc = parse_page(SHORT, watch(), comments=True)
        self.assertEqual(doc["description"], "Travel in Japan")
        self.assertEqual(doc["metrics"], {"likes": 1234, "comments": 3})
        self.assertEqual(
            [(v["author"], v["parent_id"]) for v in doc["comments"]],
            [("User a", None), ("User b", "a")],
        )
        self.assertEqual(
            len(parse_page(SHORT, watch(), comments=True, max_comments=1)["comments"]), 1
        )
        self.assertFalse(parse_page(SHORT, watch())["comments"])
        other = parse_page(SHORT, watch("0123456789B"), comments=True)
        self.assertEqual(other["description"], "Travel")
        self.assertFalse(other["metrics"])
        self.assertFalse(other["comments"])

    def test_embedded_transcript_is_offline_and_language_unknown(self):
        segment = {
            "transcriptSegmentRenderer": {
                "startMs": "500",
                "endMs": "900",
                "snippet": {"simpleText": "Hello"},
            }
        }
        renderer = {"body": {"transcriptSegmentListRenderer": {"initialSegments": [segment]}}}
        panel = {
            "engagementPanelSectionListRenderer": {
                "targetId": "engagement-panel-searchable-transcript",
                "content": {
                    "transcriptRenderer": {"content": {"transcriptSearchPanelRenderer": renderer}}
                },
            }
        }
        html = watch().replace(
            '"currentVideoEndpoint":',
            '"engagementPanels":' + json.dumps([panel]) + ', "currentVideoEndpoint":',
        )
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            cli, "public_source", side_effect=AssertionError
        ):
            path = Path(tmp) / "page.html"
            path.write_text(html)
            doc = invoke(SHORT, "--html", path, "--subtitles")
            self.assertEqual(doc["subtitles"], [dict(text="Hello", start_ms=500, end_ms=900)])
            self.assertEqual(doc["evidence"][-1]["track"]["format"], "youtube_panel")
            self.assertNotIn(
                "subtitles", invoke(SHORT, "--html", path, "--subtitles", "--language", "es")
            )
            self.assertNotIn("cues", json.dumps(invoke(SHORT, "--html", path)["tracks"]))

    def test_exact_counts(self):
        self.assertEqual(exact_count("otras 2.001 personas"), 2001)
        self.assertEqual(exact_count("0 comments"), 0)
        self.assertEqual(exact_count("2 010 autres personnes"), 2010)
        for label in ("Comentarios", "1.2K", "1,5 mil", "1M", "5 likes 7 comments", "3万"):
            self.assertIsNone(exact_count(label))

    def test_no_automatic_browser_or_missing_audio_model(self):
        with patch.object(cli, "public_source", return_value=(YT, sabr())), patch.object(
            media_pipeline, "decode"
        ) as decoder, patch.dict(os.environ, {}, clear=True):
            doc = invoke(SHORT, "--frames", "out")
            self.assertEqual(doc["branches"], {"frames": "unavailable"})
            doc = invoke(SHORT, "--allow-browser", "--transcribe")
            self.assertEqual(doc["branches"], {"transcript": "unavailable"})
            decoder.assert_not_called()

    def test_only_opt_in_fallback(self):
        with patch.object(
            media_pipeline, "decode", side_effect=ValueError("cancelled")
        ) as decoder, patch.object(media_pipeline, "decoder", return_value={}):
            msg = resolve(YT, sabr())
            result = consume(msg, "--allow-browser", "--frames", "out")
            self.assertEqual(result["media_mode"], "browser")
            self.assertEqual(decoder.call_args.args[-1], "browser")
            self.assertNotIn("PRIVATE", json.dumps(result))
            self.assertEqual(result["branches"], {"frames": "unavailable"})
            decoder.reset_mock()
            msg["post"]["subtitles"] = [dict(text="caption", start_ms=0, end_ms=500)]
            result = consume(msg, "--allow-browser", "--transcribe")
            self.assertEqual(result["branches"], {"transcript": "subtitles"})
            decoder.assert_not_called()

    def test_no_restricted_or_invalid_source(self):
        with patch.object(
            cli, "public_source", return_value=(YT, youtube(status="LOGIN_REQUIRED"))
        ), patch.object(browser_capture, "capture") as capture:
            with self.assertRaises(ValueError):
                invoke(SHORT, "--media-source", "browser", "--frames", "out")
            capture.assert_not_called()
        for platform, post in (
            ("youtube", "12345"),
            ("youtube", "</script>xx"),
            ("other", "0123456789A"),
        ):
            with self.assertRaises(ValueError):
                browser_capture.capture(platform, post, False, None)
