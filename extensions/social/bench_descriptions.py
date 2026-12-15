"""Reproduce the offline caption comparison with a user-supplied labeled corpus."""

import argparse
import json
from pathlib import Path
import unicodedata

from social_pages import parse_page


def normalized(text):
    return "".join(c for c in unicodedata.normalize("NFKC", text).casefold() if c.isalnum())


def measure(videos, labels):
    posts = {v["id"]: v for v in videos}
    if (
        len(posts) != len(videos)
        or len(posts) != len(labels)
        or set(posts) != {entry["id"] for entry in labels}
    ):
        raise ValueError("the two files must contain the same unique video IDs")
    counts = dict(
        videos=len(posts), descriptions_verified=0, places=0, preview=0, full=0, with_stickers=0
    )
    for label in labels:
        item = posts[label["id"]]
        # Replay the stored public fields, not live HTML or a platform request.
        payload = {"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": item}}}}
        script = json.dumps(payload).replace("<", "\\u003c")
        html = f'<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__">{script}</script>'
        url = f"https://www.tiktok.com/@{item['author']['uniqueId']}/video/{item['id']}"
        doc = parse_page(url, html)
        desc = doc["description"]
        if desc != (item.get("desc") or ""):
            raise ValueError("a description changed")
        counts["descriptions_verified"] += 1
        for place in label["places"]:
            counts["places"] += 1
            terms = [normalized(s) for s in [place["name"], *place.get("aliases", [])]]
            for key, fields in [
                ("preview", [desc[:160]]),
                ("full", [desc]),
                ("with_stickers", [desc, *doc["stickers"]]),
            ]:
                counts[key] += any(t and t in normalized(s) for t in terms for s in fields)
    return counts


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("posts", type=Path)
    parser.add_argument("labels", type=Path)
    args = parser.parse_args()
    print(
        json.dumps(
            measure(
                json.loads(args.posts.read_text())["videos"],
                json.loads(args.labels.read_text())["videos"],
            )
        )
    )
