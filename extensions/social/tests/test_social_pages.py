import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
from social_pages import parse_page


def script(value, ident="SIGI_STATE"):
    return f'<script id="{ident}" type="application/json">{json.dumps(value)}</script>'


class PublicPages(unittest.TestCase):
    def test_tiktok_alternate_layouts_and_comments(self):
        item = {
            "id": 123,
            "author": "sample",
            "desc": "hello #台灣 @one.two",
            "createTime": "1700000000",
            "statsV2": {"playCount": "123", "diggCount": -2},
            "stats": {"collectCount": "4"},
            "comments": [
                {
                    "cid": "111",
                    "text": "first",
                    "user": {"unique_id": "j"},
                    "reply_comment": [{"cid": "222", "text": "reply"}],
                },
                {"cid": "333", "text": "other video", "aweme_id": "999"},
            ],
            "video": {
                "subtitleInfos": [
                    {
                        "LanguageCodeName": "spa-ES",
                        "Format": "webvtt",
                        "Source": "ASR",
                        "Url": "https://v1.tiktokcdn.com/example.vtt",
                    }
                ]
            },
        }
        url = "https://www.tiktok.com/@sample/video/123"
        for html in [
            script({"ItemModule": {"123": item}}),
            script({"props": {"pageProps": {"itemInfo": {"itemStruct": item}}}}, "__NEXT_DATA__"),
        ]:
            doc = parse_page(url, html, comments=True)
            self.assertEqual(doc["author"], "@sample")
            self.assertEqual(doc["metrics"], {"views": 123, "saves": 4})
            self.assertEqual(doc["hashtags"], ["台灣"])
            self.assertEqual(doc["mentions"], ["one.two"])
            self.assertEqual(doc["tracks"][0]["kind"], "ASR")
            self.assertEqual(len(doc["comments"]), 2)
            self.assertEqual(doc["comments"][1]["parent_id"], "111")
            self.assertFalse(parse_page(url, html)["comments"])
            self.assertEqual(
                len(parse_page(url, html, comments=True, max_comments=1)["comments"]), 1
            )
            with self.assertRaises(ValueError):
                parse_page(url.replace("@sample", "@other"), html)

    def test_youtube_timedtext_and_author(self):
        url = "https://www.youtube.com/watch?v=0123456789A"
        player = {
            "videoDetails": {
                "videoId": "0123456789A",
                "title": "Test",
                "author": "Channel",
                "viewCount": "523",
                "shortDescription": "A" * 2300,
            },
            "captions": {
                "playerCaptionsTracklistRenderer": {
                    "captionTracks": [
                        {
                            "baseUrl": "https://www.youtube.com/api/timedtext?v=0123456789A",
                            "languageCode": "en",
                        }
                    ]
                }
            },
        }
        initial = {
            "currentVideoEndpoint": {"watchEndpoint": {"videoId": "0123456789A"}},
            "commentThreadRenderer": {
                "comment": {
                    "commentRenderer": {"commentId": "a", "contentText": {"simpleText": "Hello"}}
                },
                "replies": [
                    {
                        "commentRenderer": {
                            "commentId": "b",
                            "contentText": {"runs": [{"text": "Reply"}]},
                        }
                    }
                ],
            },
        }
        html = f"<script>var ytInitialPlayerResponse = {json.dumps(player)};</script><script>var ytInitialData = {json.dumps(initial)};</script>"
        doc = parse_page(url, html, comments=True)
        self.assertEqual(doc["author"], "Channel")
        self.assertEqual(len(doc["description"]), 2300)
        self.assertEqual(doc["tracks"][0]["language"], "en")
        self.assertEqual(doc["comments"][1]["parent_id"], "a")
        with self.assertRaises(ValueError):
            parse_page(url[:-1] + "B", html)

    def test_reddit_thread_boundaries(self):
        url = "https://www.reddit.com/r/travel/comments/abc/example/"
        html = """<shreddit-post permalink="/r/travel/comments/abc/example/" post-title="Topic" author="OP">
          <div slot="text-body"><p>Details</p></div></shreddit-post>
          <shreddit-comment thingid="t1_1" permalink="/r/travel/comments/abc/example/1" author="one">
          <div slot="comment">First</div>
          <shreddit-comment thingid="t1_2" permalink="/r/travel/comments/abc/example/2" author="two">
          <div slot="comment">Reply</div></shreddit-comment></shreddit-comment>
          <shreddit-comment permalink="/r/travel/comments/def/other/3"><div slot="comment">Ignore</div></shreddit-comment>"""
        doc = parse_page(url, html, comments=True)
        self.assertEqual(doc["description"], "Details")
        self.assertEqual([x["text"] for x in doc["comments"]], ["First", "Reply"])
        self.assertEqual(doc["comments"][1]["parent_id"], "t1_1")
        self.assertEqual(doc["comments"][1]["author"], "two")

    def test_instagram_and_unverified_og(self):
        url = "https://www.instagram.com/reel/Ab34/"
        html = script(
            {
                "graphql": {
                    "shortcode_media": {
                        "shortcode": "Ab34",
                        "owner": {"username": "guide"},
                        "edge_media_to_caption": {"edges": [{"node": {"text": "full content"}}]},
                    }
                }
            }
        )
        self.assertEqual(parse_page(url, html)["description"], "full content")
        meta = '<meta property="og:description" content="Preview">'
        self.assertTrue(parse_page(url, f'<link rel="canonical" href="{url}">' + meta)["warnings"])
        for bad in (
            meta,
            '<link rel="canonical" href="https://evil.example/">' + html,
            '<link rel="canonical" href="/p/Ab35/">' + html,
        ):
            with self.assertRaises(ValueError):
                parse_page(url, bad)
