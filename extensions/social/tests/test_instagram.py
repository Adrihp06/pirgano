"""Public prefetch and DASH fixtures. Network access is never needed."""

import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from instagram_fixtures import AUDIO, DASH, IGVIDEO, polaris, relay
from test_resources import IG, IGPHOTO, invoke, resolve, consume
import pirgano_social as cli
from social_pages import parse_page


class Instagram(unittest.TestCase):
    def test_prefetch_identity_and_metrics(self):
        html = relay(polaris(code="other", caption={"text": "wrong"}), polaris())
        doc = parse_page(IG, html, comments=True)
        self.assertEqual(doc["author"], "Writer")
        self.assertEqual(doc["description"], "Café 東京")
        self.assertEqual(doc["metrics"], {"views": 17, "likes": 0, "comments": 2})
        self.assertEqual(doc["published_at"], "2023-11-14T22:13:20+00:00")
        self.assertEqual(doc["comments"][0]["author"], "Someone")
        self.assertEqual(doc["comments"][1]["parent_id"], "511")
        self.assertEqual(len(parse_page(IG, html, comments=True, max_comments=1)["comments"]), 1)
        self.assertEqual(parse_page(IG, html)["comments"], [])

    def test_offline_resolution(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            cli, "public_source", side_effect=AssertionError
        ):
            path = Path(tmp) / "page.html"
            path.write_text(relay(polaris()))
            msg = invoke(IG, "--html", path, "--resolve")
            self.assertEqual(msg["post"]["origin"], "local_html")
            self.assertEqual([x["url"] for x in msg["resources"][0]["variants"]], [AUDIO, IGVIDEO])
            cap = consume(msg, "--capabilities")
            self.assertTrue(cap["available"]["video"])
            self.assertTrue(cap["available"]["audio"])
            self.assertEqual(cap["items"][0]["duration"], 4)
            self.assertNotIn("PRIVATE", json.dumps(cap))
            self.assertNotIn("PRIVATE", json.dumps(consume(msg)))
            self.assertNotIn("PRIVATE", json.dumps(invoke(IG, "--html", path, "--capabilities")))

    def test_gates_never_use_open_graph(self):
        preview = f'<link rel="canonical" href="{IG}"><meta property="og:description" content="preview"><meta property="og:video" content="{IGVIDEO}">'
        for obj in [
            polaris(user={"is_private": True}),
            polaris(is_gated=True),
            polaris(code="demo"),
            {"xig_polaris_media": {"if_not_gated_logged_out": None}},
        ]:
            with self.assertRaises(ValueError):
                resolve(IG, preview + relay(obj))
        msg = resolve(
            IG, preview + relay(polaris(can_download=False, video_url=IGVIDEO, display_url=IGPHOTO))
        )
        self.assertFalse(msg["available"]["video"])
        self.assertFalse(msg["available"]["audio"])
        self.assertTrue(msg["available"]["thumbnails"])

    def test_skip_external_dynamic_and_protected_manifests(self):
        for xml in [
            "<malformed",
            "<!DOCTYPE MPD>" + DASH,
            DASH.replace("static", "dynamic"),
            DASH.replace("<Period>", "<Period><ContentProtection/>"),
            DASH.replace("<Period>", "<Period><SegmentTemplate/>"),
            DASH.replace("<Period>", "<Period><SegmentList/>"),
            DASH.replace("<Initialization ", '<Initialization sourceURL="https://127.0.0.1/" '),
            DASH.replace("audio.cdninstagram.com", "127.0.0.1").replace(
                "scontent.fbcdn.net", "scontent.fbcdn.net.invalid"
            ),
            DASH + " " * 524288,
        ]:
            with self.subTest(xml=xml[:60]):
                msg = resolve(IG, relay(polaris(video_dash_manifest=xml)))
                self.assertEqual(msg["resources"][0]["variants"], [])
                self.assertTrue(msg["post"]["warnings"])
                self.assertEqual(msg["post"]["description"], "Café 東京")

    def test_direct_and_carousel(self):
        gallery = polaris(
            carousel_media=[
                {"media_type": 1, "display_resources": [{"src": IGPHOTO, "config_width": 300}]},
                {
                    "media_type": 2,
                    "video_versions": [{"url": IGVIDEO, "height": 480}],
                    "has_audio": False,
                    "video_dash_manifest": DASH,
                },
                {"media_type": 2, "dash_info": {"video_dash_manifest": DASH}},
                {"media_type": 2, "video_url": IGVIDEO, "can_download": False},
            ]
        )
        msg = resolve(
            IG, '<script type="application/json">' + json.dumps({"data": gallery}) + "</script>"
        )
        a, b, c, d = consume(msg, "--capabilities")["items"]
        self.assertEqual(a["variants"], [{"kind": "thumbnail", "width": 300}])
        self.assertTrue(b["video"])
        self.assertFalse(b["audio"])
        self.assertTrue(c["audio"] and c["video"])
        self.assertFalse(d["video"])

    def test_avoid_mixed_relay_and_recommendations(self):
        for html in [
            relay({"recommendation": polaris()}),
            relay(polaris()).replace("RelayPrefetchedStreamCache", "Other"),
        ]:
            with self.assertRaises(ValueError):
                parse_page(IG, html)
