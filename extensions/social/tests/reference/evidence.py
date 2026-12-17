"""Evidence points into the JSON result. Offsets count Unicode code points."""

import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3


_BOUNDARY = re.compile(r"\n|[.!?](?=\s)|[。！？]")


def fragments(text):
    start = 0
    while start < len(text):
        end = min(start + 600, len(text))
        if end < len(text):
            # Queries match one passage at a time. Prefer a sentence boundary
            # so multi-word names are less likely to straddle two passages.
            split = max((m.start() for m in _BOUNDARY.finditer(text, start + 300, end)), default=-1)
            if split == -1:
                split = text.rfind(" ", start + 300, end)
            if split != -1:
                end = split + 1
        if text[start:end].strip():
            yield start, end
        start = end


def references(doc):
    for field in ("description", "stickers", "comments", "subtitles", "transcript", "ocr"):
        values = doc.get(field) or []
        scalar = isinstance(values, str)
        for i, item in enumerate([values] if scalar else values):
            row = item if isinstance(item, dict) else {"text": item}
            text = row["text"]
            pointer = (
                "/" + field
                if scalar
                else f"/{field}/{i}" + ("/text" if isinstance(item, dict) else "")
            )
            for start, end in fragments(text):
                digest = hashlib.sha256(text[start:end].encode()).hexdigest()
                ref = {"pointer": pointer, "start": start, "end": end, "sha256": digest}
                for key in ("start_ms", "end_ms", "id", "parent_id", "box", "confidence"):
                    if key in row:
                        ref[key] = row[key]
                if field in ("transcript", "ocr"):
                    ref["source"] = doc["media_source"]
                    if "media_item" in doc:
                        ref["item"] = doc["media_item"]
                    if doc.get("media_mode") == "thumbnail":
                        ref["thumbnail_sha256"] = doc["thumbnail"]["sha256"]
                    if doc.get("media_mode") == "browser":
                        ref["timeline"] = "tab_capture"
                        if doc.get("capture_verified") is False:
                            ref["capture_verified"] = False
                    ref["method"] = "local_asr" if field == "transcript" else "local_ocr"
                    if field == "transcript" and "transcript_source" in doc:
                        ref["engine"] = doc["transcript_source"]["engine"]
                elif field == "comments":
                    ref["method"] = doc.get("comment_source", "embedded")
                elif field == "subtitles":
                    ref["track"] = doc.get("subtitle_source", {})
                ref["author"] = row.get("author") if field == "comments" else doc.get("author")
                yield ref, text[start:end]


def save(path, doc):
    # Explicit, user-owned archive. Atomic replacement, even for an empty update.
    fd = os.open(path, os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0), 0o600)
    os.close(fd)
    db = sqlite3.connect(path)
    try:
        with db:
            db.execute("CREATE TABLE IF NOT EXISTS records(source TEXT PRIMARY KEY, payload TEXT)")
            db.execute(
                "CREATE VIRTUAL TABLE IF NOT EXISTS passages USING fts5(source UNINDEXED, n UNINDEXED, text)"
            )
            source = doc.get("archive_key", doc["source"])
            db.execute(
                "INSERT OR REPLACE INTO records VALUES(?,?)",
                (source, json.dumps(doc, ensure_ascii=False, allow_nan=False)),
            )
            db.execute("DELETE FROM passages WHERE source=?", (source,))
            db.executemany(
                "INSERT INTO passages VALUES(?,?,?)",
                ((source, i, text) for i, (_, text) in enumerate(references(doc))),
            )
    finally:
        db.close()


class MissingRecord(ValueError):
    """The requested public URL is not in this archive."""


def retrieve(path, source):
    db = sqlite3.connect(Path(path).resolve(strict=True).as_uri() + "?mode=ro", uri=True)
    try:
        row = db.execute("SELECT payload FROM records WHERE source=?", (source,)).fetchone()
        if not row:
            raise MissingRecord("no archived record for this exact source")
        return json.loads(row[0])
    finally:
        db.close()


def lookup(path, query, limit=20):
    uri = Path(path).resolve(strict=True).as_uri() + "?mode=ro"
    db = sqlite3.connect(uri, uri=True)
    try:
        tokens = re.findall(r"[^\W_]+", query, re.UNICODE)
        if not 1 <= len(tokens) <= 32 or len(query) > 512:
            raise ValueError("supply 1 to 32 search terms")
        # FTS5 tokenizes unsegmented Japanese as a long token. Substring
        # matching is preferable for CJK queries on a personal archive.
        if re.search(r"[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af]", query):
            clause = " AND ".join("instr(lower(text),lower(?))>0" for _ in tokens)
            rows = db.execute(
                f"SELECT source,n,text FROM passages WHERE {clause} LIMIT ?", (*tokens, limit)
            )
        else:
            expr = " AND ".join(f'"{t}"' for t in tokens)
            rows = db.execute(
                "SELECT source,n,text FROM passages WHERE passages MATCH ? ORDER BY rank LIMIT ?",
                (expr, limit),
            )
        results = []
        last_source = None
        for source, n, text in rows:
            if source != last_source:
                doc = json.loads(
                    db.execute("SELECT payload FROM records WHERE source=?", (source,)).fetchone()[
                        0
                    ]
                )
                last_source = source
            results.append(
                dict(
                    source=doc["source"],
                    **({"archive_key": source} if "archive_key" in doc else {}),
                    captured_at=doc["captured_at"],
                    origin=doc["origin"],
                    evidence=doc["evidence"][n],
                    text=text,
                )
            )
        return results
    finally:
        db.close()
