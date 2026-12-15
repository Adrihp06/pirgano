#!/usr/bin/env python3
"""Extract a public post or analyse a local media file. JSON output only."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapters
import evidence
from captions import parse_captions, select_track

PAGE_LIMIT = 6 * 1024**2


def local_text(path):
    if not path.is_file():
        raise ValueError("expected a regular file")
    with path.open("rb") as stream:
        raw = stream.read(PAGE_LIMIT + 1)
    if len(raw) > PAGE_LIMIT:
        raise ValueError("local HTML or captions exceed 6 MiB")
    return raw.decode("utf-8-sig")


def public_source(url, track=None):
    """Use only the Rust transport. Signed query strings stay off argv and out of the index."""
    proc = subprocess.run(
        [os.environ.get("PIRGANO_BIN", "pirgano"), "social-source"],
        input=json.dumps({"url": url, "track": track}).encode(),
        timeout=18,
        capture_output=True,
    )
    if proc.returncode:
        # Never pass a signed track URL or arbitrary subprocess diagnostics to an agent.
        message = proc.stderr.lower()
        reason = next(
            (
                name
                for keyword, name in [
                    (b"robots", "robots policy"),
                    (b"cooldown", "cooldown"),
                    (b"unsupported public", "unsupported post or track"),
                    (b"unrecognized subcommand", "rebuild pirgano with --features social-extract"),
                ]
                if keyword in message
            ),
            "unavailable, blocked or unreadable",
        )
        raise ValueError(f"public source failed ({reason})")
    result = json.loads(proc.stdout)
    return result["url"], result["body"]


def read_post(args):
    from social_pages import parse_page, embedded_comments

    url = args.url
    if args.html:
        parts = urlsplit(url)
        if parts.scheme != "https" or parts.netloc not in {
            "www.tiktok.com",
            "www.youtube.com",
            "www.instagram.com",
            "www.reddit.com",
        }:
            raise ValueError("--html requires the canonical public https://www. post URL")
        if parts.fragment or (
            parts.query and (parts.hostname != "www.youtube.com" or "&" in parts.query)
        ):
            raise ValueError("remove tracking parameters from the source URL")
        body = local_text(args.html)
    else:
        url, body = public_source(url)
    doc = parse_page(url, body, comments=args.comments, max_comments=args.max_comments)
    doc.update(source=url, origin="local_html" if args.html else "public_page")
    tracks = doc.get("tracks", [])
    if args.subtitles:
        track = select_track(tracks, args.language)
        if track is None:
            doc["warnings"].append("No downloadable subtitle track for this selection.")
        else:
            try:
                _, text = public_source(url, track["url"])
                doc["subtitles"] = parse_captions(text)
                doc["subtitle_source"] = {k: track.get(k) for k in ("language", "kind", "format")}
            except (ValueError, OSError, subprocess.SubprocessError) as exc:
                reason = (
                    str(exc)
                    if str(exc).startswith("public source failed (")
                    else "unavailable or invalid timed text"
                )
                doc["warnings"].append(f"Selected public subtitle track failed ({reason}).")
    doc["tracks"] = [{k: t.get(k) for k in ("language", "kind", "format")} for t in tracks]
    if args.comments_file:
        exported = json.loads(local_text(args.comments_file))
        if (
            not isinstance(exported, dict)
            or exported.get("source") != url
            or not isinstance(exported.get("comments"), list)
        ):
            raise ValueError(
                "the comment file must identify the same source URL and contain a comments array"
            )
        doc["comments"] = embedded_comments(exported["comments"], doc["post_id"], args.max_comments)
        doc["comment_source"] = "local_file"
        doc["warnings"].append("User-supplied comments. Authorship and association are unverified.")
    elif args.comments:
        doc["comment_source"] = "embedded"
        doc["warnings"].append(
            "Only embedded public comments are included. Threads may be partial."
        )
    return doc


def extract(args):
    if args.url:
        doc = read_post(args)
    else:
        doc = dict(
            source=args.media.resolve().as_uri(),
            origin="local_media",
            title=args.media.name,
            author=None,
            warnings=[],
        )
    doc.update(schema=1, captured_at=datetime.now(timezone.utc).isoformat())
    if args.captions:
        text = local_text(args.captions)
        doc["subtitles"] = parse_captions(text)
        doc["warnings"].append(
            "Caption file supplied locally. Association with the source is unverified."
        )
        doc["subtitle_source"] = {
            "kind": "local_file",
            "language": args.language,
            "sha256": hashlib.sha256(text.encode()).hexdigest(),
        }
    if args.media:
        from social_media import analyse_media

        if not args.media.is_file():
            raise ValueError("--media requires a local regular file")
        # A supplied file is not proof of its association with a public URL.
        if args.url:
            doc["warnings"].append(
                "Media supplied locally. Association with the post is unverified."
            )
        doc["media_source"] = args.media.resolve().as_uri()
        speech = args.transcribe and not doc.get("subtitles")
        if args.transcribe and not speech:
            doc["warnings"].append("Using available subtitles. Speech recognition skipped.")
        if speech or args.ocr or args.frames or not args.transcribe:
            extra = analyse_media(
                str(args.media),
                frame_dir=str(args.frames) if args.frames else None,
                limit=args.limit,
                ocr=adapters.ocr if args.ocr else None,
                transcribe=adapters.transcribe if speech else None,
            )
            doc["warnings"].extend(extra.pop("warnings", []))
            doc.update(extra)
    doc["evidence"] = [ref for ref, _ in evidence.references(doc)]
    if args.index:
        evidence.save(args.index, doc)
    return doc


def main():
    parser = argparse.ArgumentParser(description=__doc__, prog="pirgano extract")
    parser.add_argument(
        "url", nargs="?", help="public TikTok, YouTube, Instagram post or Reddit thread"
    )
    parser.add_argument("--html", type=Path, help="offline HTML for a canonical URL")
    comments = parser.add_mutually_exclusive_group()
    comments.add_argument("--comments-file", type=Path, help="local JSON thread bound to this URL")
    comments.add_argument("--comments", action="store_true", help="include embedded comments only")
    parser.add_argument("--max-comments", type=int, default=100)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--subtitles", action="store_true", help="try one public track")
    group.add_argument("--captions", type=Path, help="local VTT, SRT, YouTube XML or JSON3")
    parser.add_argument("--language", help="preferred track language")
    parser.add_argument("--media", type=Path, help="local video or audio file you may process")
    parser.add_argument("--frames", type=Path, help="write selected frames to this directory")
    parser.add_argument("--limit", type=int, default=8, help="maximum frames or offline matches")
    parser.add_argument(
        "--ocr", action="store_true", help="read sampled frames with a local OCR runner"
    )
    parser.add_argument(
        "--transcribe",
        action="store_true",
        help="use local speech recognition if subtitles are absent",
    )
    parser.add_argument(
        "--index", type=Path, help="explicit local SQLite archive, writes only on extraction"
    )
    offline = parser.add_mutually_exclusive_group()
    offline.add_argument("--get", help="read one complete record by exact source from --index")
    offline.add_argument("--search", help="search --index offline instead of extracting")
    parser.add_argument("--json", action="store_true", help="JSON is the default output")
    args = parser.parse_args()
    if not 1 <= args.limit <= 32 or not 1 <= args.max_comments <= 500:
        parser.error("--limit must be 1..32 and --max-comments 1..500")
    if args.search is not None or args.get is not None:
        if not args.index or any(
            (
                args.url,
                args.html,
                args.media,
                args.comments,
                args.comments_file,
                args.subtitles,
                args.captions,
                args.frames,
                args.ocr,
                args.transcribe,
            )
        ):
            parser.error("offline lookup requires --index and cannot be combined with extraction")
        if args.get is not None:
            return evidence.retrieve(args.index, args.get)
        return {"results": evidence.lookup(args.index, args.search, args.limit)}
    if not args.url and (
        not args.media or args.html or args.comments or args.comments_file or args.subtitles
    ):
        parser.error("provide a post URL or --media FILE")
    if args.html and args.subtitles:
        parser.error("--html never initiates network requests. Supply --captions FILE instead")
    if not args.media and (args.ocr or args.transcribe or args.frames):
        parser.error("media processing requires --media FILE")
    return extract(args)


if __name__ == "__main__":
    try:
        print(json.dumps(main(), ensure_ascii=False, allow_nan=False))
    except (ValueError, OSError, RuntimeError, sqlite3.Error, subprocess.SubprocessError) as exc:
        print(json.dumps({"error": str(exc)}))
        sys.exit(1)
