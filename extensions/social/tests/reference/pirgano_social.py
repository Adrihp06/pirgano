#!/usr/bin/env python3
"""Extract a public post, pipe search results or analyse local media. JSON output only."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import uuid
from urllib.parse import urlsplit, parse_qs

sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapters
import evidence
import resources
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
        raise ValueError(adapters.source_error(proc.stderr))
    result = json.loads(proc.stdout)
    return result["url"], result["body"]


def read_post(args, media):
    from social_pages import parse_page, embedded_comments

    url = args.url
    if args.html:
        parts = urlsplit(url)
        if parts.scheme != "https" or parts.netloc not in {
            "www.tiktok.com",
            "www.youtube.com",
            "youtu.be",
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
    doc = parse_page(url, body, comments=args.comments, max_comments=args.max_comments, media=media)
    doc.update(source=url, origin="local_html" if args.html else "public_page")
    tracks = doc.get("tracks", [])
    if args.subtitles:
        inline = next((t for t in tracks if t.get("cues") and not args.language), None)
        track = None if args.html else select_track(tracks, args.language)
        if inline:
            doc["subtitles"] = inline["cues"]
            doc["subtitle_source"] = {k: inline[k] for k in ("language", "kind", "format")}
        elif track is None:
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
        if not doc["comments"] and doc["metrics"].get("comments", 0) > 0:
            doc["warnings"].append(
                "The post reports comments but no embedded comments were readable."
            )
        else:
            doc["warnings"].append(
                "Only embedded public comments are included. Threads may be partial."
            )
    return doc


def extract(args):
    doc, media = None, {}
    if args.url == "-" and args.media_source != "stdin":
        from media_pipeline import read_input

        allow_media = (
            args.media_source == "auto"
            and (args.ocr or args.transcribe or args.frames)
            and not (
                args.allow_browser
                or args.media
                or args.pick is not None
                or args.subtitles
                or args.comments
                or args.comments_file
                or args.html
            )
        )
        args.url, doc, media = read_input(sys.stdin.buffer, args.pick, allow_media=allow_media)
        if doc is not None and (
            args.resolve
            or args.html
            or args.media
            or args.comments
            or args.comments_file
            or args.subtitles
        ):
            raise ValueError(
                "Request comments and subtitles at the resolve stage. A handoff already includes the post."
            )
    elif args.url and args.media_source in ("auto", "direct"):
        # Only an explicitly typed file URL can enter the general HTTPS reader.
        # Search JSON and handoffs stay on the platform allowlist.
        u = urlsplit(args.url)
        if (
            u.path.lower().endswith((".mp4", ".webm", ".m4a", ".ogg", ".wav", ".flac", ".mp3"))
            and not args.html
            and not args.media
        ):
            if (
                u.scheme != "https"
                or not u.hostname
                or u.netloc != u.hostname
                or u.query
                or u.fragment
                or not args.url.isascii()
                or any(ord(c) <= 32 or c == "\\" for c in args.url)
                or any(
                    u.hostname == d or u.hostname.endswith("." + d)
                    for d in (
                        "tiktok.com",
                        "tiktokcdn.com",
                        "tiktokcdn-us.com",
                        "tiktokcdn-eu.com",
                        "tiktokv.com",
                    )
                )
            ):
                raise ValueError(
                    "Provide an unsigned public HTTPS file URL without credentials or query parameters."
                )
            if (
                args.thumbnails
                or args.audio_only
                or args.capabilities
                or args.subtitles
                or args.comments
                or args.comments_file
                or args.resolve
                or args.allow_browser
                or not (args.ocr or args.transcribe or args.frames)
            ):
                raise ValueError("File URLs require media analysis options only.")
            doc = dict(
                source=args.url,
                origin="public_file",
                title=u.path.rsplit("/", 1)[1],
                author=None,
                warnings=[],
            )
            media = {"mode": "file"}

    if args.media_source == "stdin" or media.get("mode") == "stdin":
        doc = dict(
            source=uuid.uuid4().urn, origin="stdin", title="Piped media", author=None, warnings=[]
        )
        media["mode"] = "stdin"
        if args.cite:
            from social_pages import identity

            key = identity(args.cite)
            if urlsplit(args.cite).query and not (
                key[0] == "youtube" and args.cite == "https://www.youtube.com/watch?v=" + key[1]
            ):
                raise ValueError("Use a canonical post URL without tracking parameters for --cite.")
            doc["source"] = args.cite
            doc["warnings"].append(
                "User-supplied media citation. Association with the post is unverified."
            )
    if doc is None and args.url:
        requested = urlsplit(args.url)
        if requested.hostname in ("www.instagram.com", "instagram.com"):
            slide = parse_qs(requested.query, keep_blank_values=True).get("img_index")
            if slide and args.item is None:
                if len(slide) != 1 or slide[0] not in {
                    str(i) for i in range(1, resources.MAX_ITEMS + 1)
                }:
                    raise ValueError("Invalid Instagram carousel position")
                media["default_item"] = int(slide[0])
        if args.media_source == "browser" or args.allow_browser:
            from social_pages import identity

            key = identity(args.url)
            if key[0] == "youtube":
                # Never place tracking parameters or a caller-provided origin on the local page.
                args.url = "https://www.youtube.com/watch?v=" + key[1]
            elif key[0] != "tiktok" or requested.query:
                raise ValueError("Browser capture requires a TikTok or YouTube video URL.")
            try:
                doc = read_post(args, media)
            except (OSError, ValueError, subprocess.SubprocessError):
                if args.comments_file or key[0] == "youtube":
                    raise
                doc = dict(
                    source=args.url,
                    platform="tiktok",
                    post_id=key[1],
                    origin="user_url",
                    author=None,
                    title="TikTok",
                    warnings=[
                        "Post metadata unavailable. Source URL supplied by user and unverified."
                    ],
                )
                media = {}
        else:
            doc = read_post(args, media)
    elif doc is None:
        doc = dict(
            source=args.media.resolve().as_uri(),
            origin="local_media",
            title=args.media.name,
            author=None,
            warnings=[],
        )
    if args.media_source == "browser" or args.allow_browser:
        if doc.get("platform") not in ("tiktok", "youtube"):
            raise ValueError("Browser capture requires a TikTok or YouTube video.")
        if doc["platform"] == "youtube" and not any(
            "player_heights" in entry for entry in media.get("items", [])
        ):
            raise ValueError("Browser capture requires a public, playable YouTube video.")
    if args.media_source == "browser":
        media = {"mode": "browser"}
    if media.get("mode") in ("stdin", "file", "browser"):
        media["duration"] = args.duration
    elif args.duration is not None:
        raise ValueError("--duration is for binary stdin, a file URL or browser mode.")
    doc["schema"] = 1
    doc.setdefault("captured_at", datetime.now(timezone.utc).isoformat())
    if (
        args.capabilities
        or args.resolve
        or args.thumbnails
        or args.item is not None
        or args.audio_only
    ):
        if doc.get("platform") not in ("tiktok", "youtube", "instagram"):
            raise ValueError(
                "This resource operation requires a YouTube, Instagram or TikTok post."
            )
        from media_pipeline import check_public_fields

        check_public_fields(doc)

    if doc["origin"] != "pipeline" and any(
        entry.get("server_abr") and not any(v["kind"] != "thumbnail" for v in entry["variants"])
        for entry in media.get("items", [])
    ):
        doc["warnings"].append(
            "YouTube advertises server-managed playback without supported direct streams."
        )
    args.item = args.item or media.get("default_item", 1)
    entries = media.get("items") or [resources.item(media.get("duration"))]
    if args.capabilities:
        return dict(resources.summary(doc, media), warnings=doc["warnings"])
    if args.item > len(entries) and (
        args.ocr or args.frames or args.transcribe or args.thumbnails or args.resolve
    ):
        raise ValueError("No media at this carousel position.")
    if doc.get("platform") in ("youtube", "instagram", "tiktok"):
        media["items"] = entries
        if not args.resolve and (args.ocr or args.frames or args.transcribe or args.thumbnails):
            doc["media_item"] = args.item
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
    if args.start or args.end is not None:
        doc["interval"] = {"start_ms": args.start * 1000, "end_ms": (args.end or 900) * 1000}
        if doc.get("subtitles"):
            doc["subtitles"] = [
                cue
                for cue in doc["subtitles"]
                if cue["end_ms"] > args.start * 1000 and cue["start_ms"] < (args.end or 900) * 1000
            ]
    if args.thumbnails:
        from media_pipeline import thumbnail

        thumbnail(doc, media, args)
    elif args.media:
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
            engine = adapters.voice_engine(args.speech_engine)
            extra = analyse_media(
                str(args.media),
                frame_dir=str(args.frames) if args.frames else None,
                limit=args.limit,
                start=args.start,
                end=args.end,
                ocr=adapters.ocr if args.ocr else None,
                transcribe=(
                    lambda wav: adapters.transcribe(wav, args.speech_language or "auto", engine)
                )
                if speech
                else None,
            )
            if extra.get("transcript"):
                doc["transcript_source"] = {
                    "engine": engine,
                    "requested_language": args.speech_language or "auto",
                }
            elif speech and not extra["warnings"]:
                extra["warnings"].append("No speech recognized.")
            doc["warnings"].extend(extra.pop("warnings", []))
            doc.update(extra)
    elif args.resolve or args.transcribe or args.ocr or args.frames:
        from media_pipeline import analyse_stream, handoff

        if args.resolve:
            if args.html:
                doc["warnings"].append(
                    "User-supplied Instagram HTML. Delivery links are unverified and may have expired."
                )
            if not resources.summary(doc, media)["available"]["video"]:
                doc["warnings"].append("No supported public video link was found.")
            return handoff(doc, media)
        speech = args.transcribe and not doc.get("subtitles")
        if (
            speech
            and args.audio_only
            and not resources.choose(entries[args.item - 1], "audio", args.quality)
        ):
            doc["warnings"].append(
                "No standalone audio resource advertised. Video transfer skipped."
            )
            doc["branches"] = {"transcript": "unavailable"}
        elif speech or args.ocr or args.frames:
            analyse_stream(doc, media, args, adapters.voice_engine(args.speech_engine), speech)
        else:
            doc["branches"] = {"transcript": "subtitles"}
    if args.start:
        for cue in doc.get("transcript", []):
            for field in ("start_ms", "end_ms"):
                cue[field] += args.start * 1000
    if doc.get("platform") in ("youtube", "instagram", "tiktok"):
        from media_pipeline import check_public_fields

        check_public_fields(doc)
    doc["evidence"] = [ref for ref, _ in evidence.references(doc)]
    if args.index:
        if doc.get("media_item", 1) > 1:
            doc["archive_key"] = doc["source"] + "#item=" + str(doc["media_item"])
        evidence.save(args.index, doc)
    return doc


def main():
    parser = argparse.ArgumentParser(description=__doc__, prog="pirgano extract")
    parser.add_argument(
        "--list-models",
        action="store_true",
        help="show local model options and setup links offline",
    )
    parser.add_argument(
        "url", nargs="?", help="public post or HTTPS file URL, or - for JSON or a media pipe"
    )
    parser.add_argument(
        "--pick", type=int, help="select a search result from stdin (1-based, default 1)"
    )
    parser.add_argument(
        "--resolve",
        action="store_true",
        help="emit sensitive temporary resources and the post as JSON for piping",
    )
    parser.add_argument(
        "--capabilities",
        action="store_true",
        help="list advertised formats and languages without transferring media or exposing links",
    )
    parser.add_argument("--item", type=int, help="select a carousel item (one-based, default 1)")
    parser.add_argument(
        "--quality",
        choices=("low", "auto", "high"),
        help="prefer small, balanced (default) or high resolution media",
    )
    parser.add_argument(
        "--thumbnails",
        action="store_true",
        help="read one poster instead of video, optionally use --frames DIR or --ocr",
    )
    parser.add_argument(
        "--audio-only",
        action="store_true",
        help="transcribe only standalone post audio, never transfer a combined video",
    )
    parser.add_argument(
        "--start", type=int, default=0, help="start second for analysis (inclusive)"
    )
    parser.add_argument("--end", type=int, help="end second for analysis (exclusive, maximum 900)")
    parser.add_argument(
        "--cite",
        help="public social post attribution for an external binary stdin stream (unverified, never fetched)",
    )
    parser.add_argument("--html", type=Path, help="offline HTML for a canonical URL")
    comments = parser.add_mutually_exclusive_group()
    comments.add_argument("--comments-file", type=Path, help="local JSON thread bound to this URL")
    comments.add_argument("--comments", action="store_true", help="include embedded comments only")
    parser.add_argument("--max-comments", type=int, default=100)
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--subtitles",
        action="store_true",
        help="read an embedded YouTube transcript or try one public track (offline HTML never fetches)",
    )
    group.add_argument("--captions", type=Path, help="local VTT, SRT, YouTube XML or JSON3")
    parser.add_argument("--language", help="preferred track language")
    parser.add_argument(
        "--speech-engine",
        choices=adapters.SPEECH_ENGINES,
        help="override speech engine for --transcribe (default: tinyasr unless only Whisper is configured)",
    )
    parser.add_argument(
        "--speech-language", help="spoken language code for --transcribe (default: auto)"
    )
    parser.add_argument(
        "--media-source",
        choices=("auto", "direct", "browser", "stdin"),
        help="auto (default), direct HTTPS, interactive TikTok or YouTube tab, or binary stdin",
    )
    parser.add_argument(
        "--allow-browser",
        action="store_true",
        help="in auto mode, offer interactive capture when direct TikTok or YouTube media is unavailable",
    )
    parser.add_argument(
        "--duration",
        type=int,
        help="duration in seconds for uniform sampling of stdin, a file URL or a tab (1..900)",
    )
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
    if args.list_models:
        if any(arg not in ("--list-models", "--json") for arg in sys.argv[1:]):
            parser.error("--list-models cannot be combined with extraction or lookup")
        from model_catalog import catalog

        return catalog()
    if args.cite and args.media_source != "stdin":
        parser.error("--cite requires --media-source stdin")
    if args.capabilities and (
        not args.url
        or args.index
        or args.resolve
        or args.media
        or args.thumbnails
        or args.item is not None
        or args.quality
        or args.captions
        or args.comments
        or args.comments_file
        or args.subtitles
        or args.frames
        or args.ocr
        or args.audio_only
        or args.transcribe
    ):
        parser.error(
            "--capabilities takes a post URL or pipeline input and optional --html or --pick"
        )
    if args.audio_only:
        if (
            args.frames
            or args.ocr
            or args.thumbnails
            or args.media
            or args.allow_browser
            or args.media_source in ("browser", "stdin")
        ):
            parser.error("--audio-only requires a post and cannot request video or images")
        args.transcribe = True
    if args.thumbnails and (
        args.media
        or args.html
        or args.transcribe
        or args.resolve
        or args.media_source
        or args.allow_browser
        or args.duration is not None
    ):
        parser.error(
            "--thumbnails takes a live post or resolved resources with optional --ocr and --frames"
        )
    if args.item is not None or args.quality:
        if (
            not (args.thumbnails or args.transcribe or args.frames or args.ocr)
            or args.media
            or args.media_source in ("browser", "stdin")
            or args.html
            or (args.item is not None and not 1 <= args.item <= resources.MAX_ITEMS)
        ):
            parser.error("select an item (1..20) or quality for post media analysis")
    args.quality = args.quality or "auto"
    if args.start or args.end is not None:
        if (
            args.resolve
            or args.thumbnails
            or args.capabilities
            or not (args.frames or args.ocr or args.transcribe or args.subtitles or args.captions)
            or not 0 <= args.start < (args.end if args.end is not None else 900) <= 900
        ):
            parser.error("choose an analysis interval with 0 <= start < end <= 900 seconds")
    if args.media_source or args.allow_browser or args.duration is not None:
        if (
            args.search is not None
            or args.get is not None
            or args.media
            or args.html
            or args.resolve
            or not (args.transcribe or args.frames or args.ocr)
        ):
            parser.error(
                "stream modes require --transcribe, --frames or --ocr and cannot use offline or resolve input"
            )
        if args.duration is not None and not 1 <= args.duration <= 900:
            parser.error("--duration must be 1..900")
        if args.allow_browser and args.media_source not in (None, "auto"):
            parser.error("--allow-browser requires auto mode")
    args.media_source = args.media_source or "auto"
    if args.media_source == "stdin":
        if (
            args.url not in (None, "-")
            or args.pick is not None
            or args.comments
            or args.comments_file
            or args.subtitles
        ):
            parser.error(
                "binary stdin cannot be combined with a post URL, search JSON or post options"
            )
        args.url = "-"
    if args.pick is not None and args.url != "-":
        parser.error("--pick requires - as input")
    if args.resolve and (
        not args.url
        or args.index
        or args.media
        or args.ocr
        or args.frames
        or (args.html and not args.url.startswith("https://www.instagram.com/"))
    ):
        parser.error(
            "--resolve accepts a post URL, search input or an Instagram URL with --html. Pipe to a separate media or index stage"
        )
    if args.speech_engine and not args.transcribe:
        parser.error("--speech-engine requires --transcribe")
    if args.speech_language is not None and not args.transcribe:
        parser.error("--speech-language requires --transcribe")
    if not 1 <= args.limit <= 32 or not 1 <= args.max_comments <= 500:
        parser.error("--limit must be 1..32 and --max-comments 1..500")
    if args.search is not None or args.get is not None:
        if not args.index or any(
            (
                args.url,
                args.thumbnails,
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
    if (
        args.html
        and args.subtitles
        and not (args.url or "").startswith(("https://www.youtube.com/", "https://youtu.be/"))
    ):
        parser.error("--html never initiates network requests. Supply --captions FILE instead")
    if not args.media and args.html and (args.ocr or args.transcribe or args.frames):
        parser.error("--html never initiates network requests. Supply --media FILE instead")
    return extract(args)


if __name__ == "__main__":
    try:
        print(json.dumps(main(), ensure_ascii=False, allow_nan=False))
    except (ValueError, OSError, RuntimeError, sqlite3.Error, subprocess.SubprocessError) as exc:
        print(json.dumps({"error": str(exc)}))
        sys.exit(1)
