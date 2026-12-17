"""Regression cases for measuring extracted posts against independent labels."""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "reference"))
import evidence
from bench_descriptions import measure


class ArchiveQuality(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.index = Path(tmp.name) / "test.sqlite3"
        self.items = [
            {
                "id": "1",
                "author": {"uniqueId": "demo"},
                "desc": "旅" * 161 + " Cafe North",
                "createTime": 1,
                "stickersOnItem": [{"stickerText": ["紅鶴"]}],
            },
            {"id": "2", "author": {"uniqueId": "demo"}, "desc": "Not archived"},
        ]
        self.labels = [
            {
                "id": "1",
                "places": [{"name": "Cafe North"}, {"name": "Benizuru", "aliases": ["紅鶴"]}],
            },
            {"id": "2", "places": [{"name": "Not archived"}]},
        ]
        self.doc = dict(
            source="https://www.tiktok.com/@demo/video/1",
            author="@demo",
            platform="tiktok",
            post_id="1",
            description=self.items[0]["desc"],
            stickers=["紅鶴"],
            published_at="1970-01-01T00:00:01+00:00",
            origin="pipeline",
            captured_at="2026-01-01T00:00:00+00:00",
        )

    def save(self):
        self.doc["evidence"] = [ref for ref, _ in evidence.references(self.doc)]
        evidence.save(self.index, self.doc)

    def test_missing_posts_count_and_aliases_do_not_replace_primary_queries(self):
        self.save()
        score = measure(self.items, self.labels, self.index)
        self.assertEqual(
            (score["videos"], score["read"], score["descriptions_verified"]), (2, 1, 1)
        )
        self.assertEqual(
            (score["places"], score["preview"], score["full"], score["with_stickers"]), (3, 0, 1, 2)
        )
        self.assertEqual((score["name_top5"], score["name_or_alias_top5"]), (1, 2))
        self.assertEqual(score["details"][0]["places"][1]["field"], "stickers/0")
        self.assertFalse(score["details"][1]["present"])
        self.assertEqual(measure(self.items, self.labels)["full"], 2)

    def test_changed_text_is_not_scored_from_reference(self):
        self.doc.update(description="Changed", stickers=[], published_at=None)
        self.save()
        score = measure(self.items, self.labels, self.index)
        for key in (
            "descriptions_verified",
            "exact_stickers",
            "exact_dates",
            "with_stickers",
            "name_top5",
        ):
            self.assertEqual(score[key], 0)

    def test_wrong_identity_fails(self):
        self.doc["author"] = "@other"
        self.save()
        with self.assertRaisesRegex(ValueError, "identity mismatch"):
            measure(self.items, self.labels, self.index)
