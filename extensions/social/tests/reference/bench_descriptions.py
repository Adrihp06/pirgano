"""Measure caption fidelity, place mentions and offline retrieval on labelled TikToks."""

import argparse
from datetime import datetime
import json
from pathlib import Path
import unicodedata

import evidence
from social_pages import parse_page


def normalized(text):
    return "".join(c for c in unicodedata.normalize("NFKC", text).casefold() if c.isalnum())


def replay(item, url):
    payload = {"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": item}}}}
    script = json.dumps(payload).replace("<", "\\u003c")
    html = f'<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__">{script}</script>'
    return parse_page(url, html)


def rank(index, term, url):
    # The CLI ranks evidence passages, so do not deduplicate or reorder the hits.
    for i, hit in enumerate(evidence.lookup(index, term, limit=5), 1):
        if hit["source"] == url:
            return i
    return None


def measure(videos, labels, index=None):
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
    if index is not None:
        counts.update(
            read=0,
            exact_dates=0,
            dated_references=0,
            exact_stickers=0,
            name_top5=0,
            name_or_alias_top5=0,
            details=[],
        )
    for label in labels:
        item = posts[label["id"]]
        author = item["author"]["uniqueId"]
        url = f"https://www.tiktok.com/@{author}/video/{item['id']}"
        if index is None:
            doc = replay(item, url)
        else:
            try:
                doc = evidence.retrieve(index, url)
            except evidence.MissingRecord:
                doc = None
            row = dict(id=item["id"], source=url, present=doc is not None, places=[])
            counts["details"].append(row)
            if doc is not None:
                if (
                    doc.get("platform") != "tiktok"
                    or doc.get("post_id") != item["id"]
                    or doc.get("source") != url
                    or doc.get("author") != "@" + author
                ):
                    raise ValueError(f"archive identity mismatch for {item['id']}")
                counts["read"] += 1
                expected = [
                    s
                    for group in item.get("stickersOnItem", [])
                    for s in group.get("stickerText", [])
                    if s.strip()
                ]
                row["exact_stickers"] = doc["stickers"] == expected
                counts["exact_stickers"] += row["exact_stickers"]
                if item.get("createTime") is not None:
                    counts["dated_references"] += 1
                    date = doc.get("published_at")
                    row["exact_date"] = bool(date) and datetime.fromisoformat(
                        date
                    ).timestamp() == int(item["createTime"])
                    counts["exact_dates"] += row["exact_date"]
        desc = doc["description"] if doc is not None else ""
        exact = doc is not None and desc == (item.get("desc") or "")
        if index is None and not exact:
            raise ValueError("a description changed")
        counts["descriptions_verified"] += exact
        if index is not None:
            row["exact_description"] = exact
        stickers = doc["stickers"] if doc is not None else []
        fields = [("preview", normalized(desc[:160])), ("full", normalized(desc))]
        fields.extend((f"stickers/{i}", normalized(s)) for i, s in enumerate(stickers))
        for place in label["places"]:
            counts["places"] += 1
            terms = [place["name"], *place.get("aliases", [])]
            match = next(
                (
                    (field, t)
                    for field, text in fields
                    for t in terms
                    if normalized(t) and normalized(t) in text
                ),
                (None, None),
            )
            field, matched = match
            counts["preview"] += field == "preview"
            counts["full"] += field in ("preview", "full")
            counts["with_stickers"] += field is not None
            if index is not None:
                hits = {term: rank(index, term, url) for term in terms if normalized(term)}
                counts["name_top5"] += bool(hits.get(place["name"]))
                counts["name_or_alias_top5"] += any(hits.values())
                row["places"].append(
                    dict(name=place["name"], field=field, matched=matched, ranks=hits)
                )
    return counts


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("posts", type=Path)
    parser.add_argument("labels", type=Path)
    parser.add_argument(
        "--index",
        type=Path,
        help="evaluate an existing extraction archive instead of replaying the snapshots",
    )
    args = parser.parse_args()
    print(
        json.dumps(
            measure(
                json.loads(args.posts.read_text())["videos"],
                json.loads(args.labels.read_text())["videos"],
                args.index,
            ),
            ensure_ascii=False,
        )
    )
