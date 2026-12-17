"""Public post -> temporary link -> one bounded stream -> independent decoders."""

import html
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import sys
import time
from urllib.parse import unquote, urlsplit

import adapters
import resources
from social_media import MAX_SECONDS, WIDTH, collect_frames
from social_pages import identity

KIND = "pirgano.media.v1"
MAX_INPUT = 16 * 1024**2
FAILURES = (ValueError, OSError, subprocess.SubprocessError)
MEDIA_HOST = re.compile(
    r"(?:\.ytimg\.com|img\.youtube\.com|www\.youtube\.com/api/timedtext|\.(?:googlevideo|cdninstagram|fbcdn)\.(?:com|net)|v16-webapp-prime\.tiktok\.com|\.tiktokcdn(?:-us|-eu)?\.com)\.?[/:?#\\]",
    re.I,
)


class SourceFailure(ValueError):
    """The public transport could not supply a usable stream."""


def media_link(value):
    if not isinstance(value, str) or len(value) > 16384 or not value.isascii():
        return False
    try:
        parts = urlsplit(value)
    except ValueError:
        return False
    return (
        parts.scheme == "https"
        and parts.netloc == parts.hostname
        and not parts.fragment
        and not any(ord(c) <= 32 or c == "\\" for c in value)
        and (
            parts.hostname == "v16-webapp-prime.tiktok.com"
            or parts.hostname.endswith((".tiktokcdn.com", ".tiktokcdn-eu.com", ".tiktokcdn-us.com"))
        )
        and "/video/" in parts.path
    )


def check_public_fields(doc):
    """Keep playback links out of public fields, even in nested or encoded metadata."""
    text = json.dumps(doc, ensure_ascii=False)
    for _ in range(5):
        if MEDIA_HOST.search(text):
            raise ValueError("temporary media URL in public metadata")
        decoded = html.unescape(unquote(text))
        if decoded == text:
            return
        text = decoded
    raise ValueError("excessively encoded metadata")


def handoff(doc, media):
    # This explicit output is sensitive. Never merge its URL into evidence or SQLite.
    check_public_fields(doc)
    summary = resources.summary(doc, media)
    if doc["platform"] != "tiktok":
        return dict(
            kind=resources.KIND,
            post=doc,
            resources=media.get("items") or [resources.item()],
            **summary,
        )
    return dict(
        resources=media.get("items") or [resources.item(media.get("duration"))],
        available=summary["available"],
        languages=summary["languages"],
        items=summary["items"],
        platform="tiktok",
        availability="advertised",
        kind=KIND,
        source=doc["source"],
        media_url=media.get("url"),
        duration=media.get("duration"),
        post=doc,
    )


def validate_post(post):
    """Only allow fields emitted by a social parser to reach evidence or SQLite."""

    def require(ok):
        if not ok:
            raise ValueError("invalid handoff metadata")

    def strings(row, names):
        require(isinstance(row, dict) and row.keys() <= set(names))
        require(all(v is None or isinstance(v, str) for v in row.values()))

    require(isinstance(post.get("description"), str) and isinstance(post.get("captured_at"), str))
    for key in ("author", "title", "language", "published_at", "comment_source"):
        require(post.get(key) is None or isinstance(post[key], str))
    for key in ("warnings", "stickers", "mentions", "hashtags"):
        require(isinstance(post.get(key), list) and all(isinstance(s, str) for s in post[key]))
    metrics = post.get("metrics")
    require(isinstance(metrics, dict) and all(type(n) is int and n >= 0 for n in metrics.values()))
    require(isinstance(post.get("tracks"), list))
    for track in post["tracks"]:
        strings(track, ("language", "kind", "format"))
    if "subtitle_source" in post:
        strings(post["subtitle_source"], ("language", "kind", "format", "sha256"))
    for key, limit in (("comments", 500), ("subtitles", 20000)):
        rows = post.get(key, [])
        require(isinstance(rows, list) and len(rows) <= limit)
        for row in rows:
            require(isinstance(row, dict) and isinstance(row.get("text"), str))
            if key == "comments":
                strings(row, ("id", "parent_id", "text", "author"))
            else:
                require(row.keys() == {"start_ms", "end_ms", "text"})
                start, end = row["start_ms"], row["end_ms"]
                require(type(start) is int and type(end) is int and 0 <= start < end <= 604800000)
    check_public_fields(post)


def read_input(stream, pick, *, allow_media=False):
    prefix = b""
    if allow_media:
        # Stay below the buffered layer: stdin ingestion continues with os.read.
        raw_stream = getattr(stream, "raw", stream)
        while len(prefix) < 12:
            part = raw_stream.read(12 - len(prefix))
            if not part:
                break
            prefix += part
        if prefix.startswith((b"\x1aE\xdf\xa3", b"RIFF", b"OggS", b"fLaC", b"ID3")) or (
            prefix[4:8] == b"ftyp" and prefix.startswith(b"\x00")
        ):
            return "-", None, {"mode": "stdin", "prefix": prefix}
    raw = prefix + stream.read(MAX_INPUT + 1 - len(prefix))
    if len(raw) > MAX_INPUT:
        raise ValueError("pipeline input exceeds 16 MiB")
    try:
        data = json.loads(raw)
        json.dumps(data, ensure_ascii=False, allow_nan=False).encode()
    except (ValueError, RecursionError):
        raise ValueError("expected search JSON, a post URL object or a media handoff") from None
    if not isinstance(data, dict):
        raise ValueError("expected one JSON object")
    if data.get("kind") in (KIND, resources.KIND):
        if pick is not None:
            raise ValueError("--pick requires search results")
        doc = data.get("post")
        url = data.get("source")
        if not isinstance(doc, dict) or not isinstance(url, str):
            raise ValueError("invalid media handoff")
        key = identity(url)
        link = data.get("media_url")
        if (
            doc.get("source") != url
            or doc.get("post_id") != key[1]
            or doc.get("platform") != key[0]
        ):
            raise ValueError("Invalid handoff identity")
        if data["kind"] == KIND:
            if (
                key[0] != "tiktok"
                or urlsplit(url).query
                or (
                    link is not None
                    and (str(doc.get("author")).casefold() != "@" + key[2] or not media_link(link))
                )
            ):
                raise ValueError("invalid TikTok handoff identity or host")
            media = dict(url=link, duration=data.get("duration"))
            if "resources" in data:
                media["items"] = resources.validated(key, data["resources"])
        else:
            if (
                key[0] not in ("youtube", "instagram")
                or data.get("platform") != key[0]
                or link is not None
                or (key[0] == "youtube" and url != "https://www.youtube.com/watch?v=" + key[1])
                or (key[0] == "instagram" and urlsplit(url).query)
            ):
                raise ValueError("Invalid media handoff platform or source")
            media = {"items": resources.validated(key, data.get("resources"))}
            index = data.get("default_item", 1)
            if type(index) is not int or not 1 <= index <= len(media["items"]):
                raise ValueError("Invalid handoff carousel position")
            media["default_item"] = index
        # Input from another process is untrusted. Never execute embedded options,
        # open paths, trust supplied evidence or claim the association is verified.
        post = {
            k: doc[k]
            for k in (
                "source",
                "platform",
                "post_id",
                "author",
                "title",
                "description",
                "language",
                "published_at",
                "metrics",
                "stickers",
                "hashtags",
                "mentions",
                "tracks",
                "comments",
                "comment_source",
                "subtitles",
                "subtitle_source",
                "warnings",
                "captured_at",
            )
            if k in doc
        }
        validate_post(post)
        if (
            key[0] == "tiktok"
            and media.get("duration") is not None
            and (type(media["duration"]) is not int or not 0 <= media["duration"] <= 604800)
        ):
            raise ValueError("Invalid handoff duration")
        post["origin"] = "pipeline"
        post["warnings"].append("User-supplied pipeline input. Media association is unverified.")
        return url, post, media
    if "kind" in data or data.get("availability") == "advertised":
        raise ValueError("Expected a supported --resolve handoff")
    if "results" in data:
        rows = data["results"]
        pos = 1 if pick is None else pick
        if (
            not isinstance(rows, list)
            or not 1 <= pos <= len(rows)
            or not isinstance(rows[pos - 1], dict)
        ):
            raise ValueError("no search result at this position")
        data = rows[pos - 1]
    elif pick is not None:
        raise ValueError("--pick requires search results")
    url = data.get("url") or data.get("source")
    if not isinstance(url, str) or not url.startswith("https://"):
        raise ValueError("expected an HTTPS post URL")
    return url, None, {}


# For live/unknown lengths, sample densely at first then spread out. Input
# to select is fixed at 2 fps so these indices also define the timestamps.
LIVE_TICKS = tuple(round(i + (1798 - 47) * (i / 47) ** 3) for i in range(48))


def decoder(duration, count, audio, start=0):
    # Each decoder consumes only its own track. A missing stream or broken
    # muxer cannot terminate the other decoder. Both share the Rust reader.
    base = [
        adapters.executable("ffmpeg"),
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "pipe",
        "-format_whitelist",
        "mov,matroska,webm,ogg,wav,mp3,flac,aac",
        "-max_pixels",
        str(4096 * 2304),
        "-threads",
        "1",
        "-filter_threads",
        "1",
    ]
    output = ["-i", "pipe:0", "-threads", "1", "-t", str(duration or MAX_SECONDS - start)]
    commands = {}
    if count:
        sample_filter = (
            f"fps={count}/{duration}:start_time=0,"
            if duration
            else "fps=2:start_time=0,select='" + "+".join(f"eq(n,{i})" for i in LIVE_TICKS) + "',"
        )
        commands["video"] = [
            *base,
            "-an",
            *output,
            "-map",
            "0:v:0",
            "-vf",
            (f"trim=start={start},setpts=PTS-STARTPTS," if start else "")
            + sample_filter
            + "scale=w='min(iw,1280)':h='min(ih,1280)':force_original_aspect_ratio=decrease",
            "-vsync",
            "0",
            "-frames:v",
            str(count),
            "-c:v",
            "png",
            "frame-%04d.png",
        ]
    if audio:
        commands["audio"] = [
            *base,
            "-vn",
            *output,
            "-map",
            "0:a:0",
            *(["-af", f"atrim=start={start},asetpts=PTS-STARTPTS"] if start else []),
            "-c:a",
            "pcm_s16le",
            "-ac",
            "1",
            "-ar",
            "16000",
            "audio.wav",
        ]
    return commands


def diagnostic(stream):
    # Drain continuously to avoid blocking either end. Never persist raw diagnostics.
    head = stream.read(4096)
    while stream.read(65536):
        pass
    return head


def ingest_stdin(feed, prefix=b""):
    # Use a pipe reader with a bounded queue so even a stalled producer has
    # a deadline. os.read never holds the buffered stdin lock on shutdown.
    import queue
    import threading

    packets = queue.Queue(maxsize=2)
    stopped = threading.Event()
    fd = sys.stdin.fileno()

    def read():
        while not stopped.is_set():
            try:
                packet = os.read(fd, 65536)
            except OSError:
                packet = None
            while not stopped.is_set():
                try:
                    packets.put(packet, timeout=1)
                    break
                except queue.Full:
                    continue
            if not packet:
                return

    if sys.stdin.isatty():
        raise ValueError("Pipe a media stream to stdin.")
    threading.Thread(target=read, daemon=True).start()
    deadline = time.monotonic() + MAX_SECONDS + 30
    total = len(prefix)
    try:
        if prefix and not feed(prefix):
            return
        while True:
            try:
                packet = packets.get(timeout=max(0, min(30, deadline - time.monotonic())))
            except queue.Empty:
                raise ValueError("Media input timed out.") from None
            if packet is None or (not packet and not total):
                raise ValueError("Empty or unreadable media input.")
            if not packet:
                return
            total += len(packet)
            if total > 128 * 1024**2 or time.monotonic() > deadline:
                raise ValueError("Media input exceeds 128 MiB or the time limit.")
            if not feed(packet):
                return
    finally:
        stopped.set()


def decode(url, link, commands, work, mode="direct", *, prefix=b""):

    from concurrent.futures import ThreadPoolExecutor
    from contextlib import ExitStack, suppress
    from threading import Timer

    with ThreadPoolExecutor(max_workers=3) as readers, ExitStack() as stack:

        def close_input(stream):
            # A buffered flush after killing the decoder must not mask the
            # transport error that caused ExitStack to unwind (Python 3.14).
            with suppress(BrokenPipeError):
                stream.close()

        def spawn(command, **opts):
            process = stack.enter_context(
                subprocess.Popen(command, stdin=subprocess.PIPE, stderr=subprocess.PIPE, **opts)
            )
            # A stalled reader or writer must not keep the other pipes open.
            timer = Timer(1080 if mode in ("browser", "stdin") else 120, process.kill)
            timer.start()
            stack.callback(timer.cancel)
            stack.callback(close_input, process.stdin)
            stack.callback(process.kill)
            return process, readers.submit(diagnostic, process.stderr)

        children = {}
        failures = {}
        for track, cmd in commands.items():
            try:
                children[track] = spawn(cmd, cwd=work, stdout=subprocess.DEVNULL)
            except OSError:
                failures[track] = "failed"
        if not children:
            return failures
        active = [p.stdin for p, _ in children.values()]

        def feed(chunk):
            for pipe in active.copy():
                try:
                    pipe.write(chunk)
                except BrokenPipeError:
                    active.remove(pipe)
                    close_input(pipe)
            return bool(active)

        if mode == "stdin":
            ingest_stdin(feed, prefix)
        elif mode == "browser":
            from browser_capture import capture

            platform, post_id, *_ = identity(url)
            capture(platform, post_id, "audio" in children, feed, visual="video" in children)
        else:
            source, errors = spawn(
                [os.environ.get("PIRGANO_BIN", "pirgano"), "social-source"],
                stdout=subprocess.PIPE,
            )
            with suppress(BrokenPipeError):
                source.stdin.write(
                    json.dumps(
                        {"url": url, "file": True}
                        if mode == "file"
                        else {"url": url, "media": link}
                    ).encode()
                )
                source.stdin.close()
            while active and (chunk := source.stdout.read1(65536)):
                feed(chunk)
            # When all decoders stop at their sampling limits, let the sender see
            # EPIPE. A real network, policy or size failure still rejects the input.
            source.stdout.close()
            try:
                code = source.wait(timeout=5)
            except subprocess.TimeoutExpired:
                if active:
                    raise
                # The sender can still be waiting on a remote read after the last
                # decoder closed its input. Nothing consumes further bytes.
                source.kill()
                source.wait()
                code = 0
            if code:
                detail = errors.result()
                if active or b"decoder closed the media pipe" not in detail:
                    raise SourceFailure(adapters.source_error(detail))
        for pipe in active:
            close_input(pipe)
        for track, (proc, err) in children.items():
            if proc.wait():
                failures[track] = "empty" if b"matches no streams" in err.result() else "failed"
        return failures


def samples(work, duration, count):
    size = WIDTH * 54
    files = sorted(work.glob("frame-*.png"))
    if not files or len(files) > count:
        raise ValueError("no usable video samples")
    pixels = subprocess.run(
        [
            adapters.executable("ffmpeg"),
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-threads",
            "1",
            "-i",
            "frame-%04d.png",
            "-frames:v",
            str(count),
            "-vf",
            "scale=96:54,format=gray",
            "-threads",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        cwd=work,
        capture_output=True,
        timeout=45,
        check=True,
    ).stdout
    if len(pixels) != len(files) * size:
        raise ValueError("incomplete frame samples")
    for i, path in enumerate(files):
        at = round(i * duration * 1000 / count) if duration else LIVE_TICKS[i] * 500
        yield at, path, pixels[i * size : (i + 1) * size]


def analyse_stream(doc, media, args, engine, speech):
    status = doc["branches"] = {}
    if args.transcribe:
        status["transcript"] = "pending" if speech else "subtitles"
    if args.frames:
        status["frames"] = "pending"
    if args.ocr:
        status["ocr"] = "pending"
    mode = media.get("mode", "direct")
    doc["media_mode"] = "direct" if mode == "file" else mode
    link, duration = media.get("url"), media.get("duration")
    if mode == "direct" and doc.get("platform") in ("youtube", "instagram"):
        analyse_tracks(doc, media, args, engine, speech)
        if (
            args.allow_browser
            and doc["platform"] == "youtube"
            and all(state in ("unavailable", "empty", "subtitles") for state in status.values())
        ):
            return analyse_stream(doc, {"mode": "browser"}, args, engine, speech)
        return
    if mode == "browser" and doc["platform"] == "youtube":
        # Do not request tab audio for a missing ASR model or when captions suffice.
        if speech:
            try:
                adapters.check_voice(args.speech_language or "auto", engine)
            except FAILURES as exc:
                status["transcript"] = "unavailable"
                doc["warnings"].append(
                    str(exc) if isinstance(exc, ValueError) else "Speech model unavailable."
                )
                speech = False
        if args.ocr:
            try:
                from local_ocr import model_dir

                for role in ("det", "rec"):
                    model_dir(role)
            except FAILURES:
                status["ocr"] = "unavailable"
                doc["warnings"].append("Configure local OCR models before tab capture.")
        if not any(value == "pending" for value in status.values()):
            return
    if mode == "direct" and (
        not media_link(link) or type(duration) is not int or not 0 < duration <= 604800
    ):
        doc["warnings"].append("No supported public TikTok MP4 with a known duration.")
        status.update({k: "unavailable" for k, v in status.items() if v == "pending"})
        if args.allow_browser and doc.get("platform") == "tiktok":
            return analyse_stream(doc, {"mode": "browser"}, args, engine, speech)
        return
    if duration and duration > MAX_SECONDS and not args.end:
        doc["warnings"].append("Only the first 15 minutes can be analysed.")
    stop = min(duration or MAX_SECONDS, args.end or MAX_SECONDS)
    if args.start >= stop:
        raise ValueError("Interval starts outside the media")
    if duration or args.end:
        duration = stop - args.start
    count = 0
    if args.frames or status.get("ocr") == "pending":
        count = min(max(12, args.limit * 3), 48, duration * 2) if duration else len(LIVE_TICKS)
    with tempfile.TemporaryDirectory(prefix="pirgano-pipe-") as tmp:
        work = Path(tmp)
        try:
            failures = decode(
                doc["source"],
                link,
                decoder(duration, count, speech, args.start),
                work,
                mode,
                prefix=media.get("prefix", b""),
            )
        except FAILURES as exc:
            status.update({k: "unavailable" for k, v in status.items() if v == "pending"})
            doc["warnings"].append(
                str(exc)
                if isinstance(exc, ValueError)
                else "Media transport or decoder unavailable."
            )
            if (
                mode == "direct"
                and args.allow_browser
                and doc.get("platform") == "tiktok"
                and isinstance(exc, SourceFailure)
            ):
                return analyse_stream(doc, {"mode": "browser"}, args, engine, speech)
            return
        if (
            mode == "direct"
            and args.allow_browser
            and failures
            and (not speech or "audio" in failures)
            and (not count or "video" in failures)
        ):
            doc["warnings"].append("The requested tracks could not be decoded directly.")
            return analyse_stream(doc, {"mode": "browser"}, args, engine, speech)
        doc["media_source"] = doc["source"]
        if mode == "asset":
            doc["media_mode"] = "direct"
        if mode == "browser":
            if doc["platform"] == "youtube":
                doc["capture_verified"] = False
                doc["warnings"].append(
                    "The selected tab and its audio cannot be verified against this YouTube URL."
                )
            doc["warnings"].append(
                "User-shared tab. Media timestamps refer to capture time, not the original timeline."
            )
        if speech:
            wav = work / "audio.wav"
            if "audio" in failures or not wav.is_file() or wav.stat().st_size <= 80:
                state = failures.get("audio", "failed")
                status["transcript"] = state
                doc["warnings"].append(
                    "No audio track." if state == "empty" else "Audio decoding failed."
                )
            else:
                try:
                    doc["transcript"] = adapters.transcribe(
                        wav, args.speech_language or "auto", engine
                    )
                    status["transcript"] = "ok" if doc["transcript"] else "empty"
                    doc["transcript_source"] = dict(
                        engine=engine, requested_language=args.speech_language or "auto"
                    )
                except FAILURES:
                    status["transcript"] = "failed"
                    doc["warnings"].append(
                        "Speech recognition failed. Check the local speech model and runtime."
                    )
        if not count:
            return

        if "video" in failures:
            state = failures["video"]
            for field in ("ocr", "frames"):
                if field in status:
                    status[field] = state
            doc["warnings"].append(
                "No video track." if state == "empty" else "Video decoding failed."
            )
            return

        def read_image(path):
            if status["ocr"] == "failed":
                return []
            try:
                return adapters.ocr(path)
            except FAILURES:
                status["ocr"] = "failed"
                doc["warnings"].append("OCR failed. Check the local model and runtime.")
                return []

        doc.update(
            frames=[],
            ocr=[],
            sampling=dict(
                duration_ms=duration * 1000 if duration else None,
                samples=len(list(work.glob("frame-*.png"))),
            ),
        )
        try:
            collect_frames(
                doc,
                (
                    (at + args.start * 1000, path, pixels)
                    for at, path, pixels in samples(work, duration, count)
                ),
                args.limit,
                args.frames,
                read_image if status.get("ocr") == "pending" else None,
            )
        except FAILURES:
            doc["warnings"].append("Frame sampling or export failed.")
            if args.frames:
                status["frames"] = "failed"
            if args.ocr and not doc["ocr"]:
                status["ocr"] = "failed"
        for field in ("ocr", "frames"):
            if status.get(field) == "pending":
                status[field] = "ok" if doc[field] else "empty"


def analyse_tracks(doc, media, args, engine, speech):
    """Prefer one combined resource for both branches and standalone audio for speech."""
    from copy import copy

    status = doc["branches"]
    entry = media["items"][args.item - 1]
    audio = resources.choose(entry, "audio", args.quality)
    video = resources.choose(entry, "video", args.quality)
    both = resources.choose(entry, "combined", args.quality)
    visual = bool(args.ocr or args.frames)
    if visual and entry.get("image"):
        thumbnail(doc, media, args)
        if args.transcribe:
            doc["branches"]["transcript"] = "empty" if speech else "subtitles"
        return
    if visual and speech and both:
        audio = video = both
    else:
        video = video or both
        audio = audio or both
    jobs = {}
    for track, needed, row in (("audio", speech, audio), ("video", visual, video)):
        if not needed:
            continue
        if not row:
            for field in ("transcript",) if track == "audio" else ("ocr", "frames"):
                if field in status:
                    status[field] = "unavailable"
            doc["warnings"].append(f"No supported direct {track} resource was advertised.")
            continue
        jobs.setdefault(row["url"], set()).add(track)
    doc["selected_formats"] = []
    for link, tracks in jobs.items():
        row = audio if "audio" in tracks else video
        doc["selected_formats"].append({k: v for k, v in row.items() if k != "url"})
        opts = copy(args)
        opts.transcribe = "audio" in tracks
        if "video" not in tracks:
            opts.ocr = False
            opts.frames = None
        part = {"source": doc["source"], "warnings": []}
        analyse_stream(
            part,
            dict(mode="asset", url=link, duration=entry["duration"]),
            opts,
            engine,
            opts.transcribe,
        )
        status.update(part.pop("branches"))
        doc["warnings"].extend(part.pop("warnings"))
        part.pop("media_mode", None)
        doc.update(part)


def thumbnail(doc, media, args):
    """Decode a single bounded still. An image has no video timestamp."""
    import hashlib

    status = doc["branches"] = {"thumbnails": "unavailable"}
    if args.ocr:
        status["ocr"] = "unavailable"
    if args.frames:
        status["frames"] = "unavailable"
    row = resources.choose(media["items"][args.item - 1], "thumbnail", args.quality)
    if not row:
        doc["warnings"].append("No supported thumbnail advertised.")
        return
    with tempfile.TemporaryDirectory(prefix="pirgano-thumb-") as tmp:
        path = Path(tmp) / "thumbnail.png"
        try:
            proc = subprocess.run(
                [os.environ.get("PIRGANO_BIN", "pirgano"), "social-source"],
                input=json.dumps({"url": doc["source"], "thumbnail": row["url"]}).encode(),
                capture_output=True,
                timeout=105,
            )
            if proc.returncode:
                raise SourceFailure(adapters.source_error(proc.stderr))
            raw = proc.stdout
            if len(raw) > 6 * 1024**2:
                raise ValueError("Thumbnail exceeds 6 MiB.")
            fmt = (
                "png_pipe"
                if raw.startswith(b"\x89PNG\r\n\x1a\n")
                else "jpeg_pipe"
                if raw.startswith(b"\xff\xd8\xff")
                else "webp_pipe"
                if raw.startswith(b"RIFF") and raw[8:12] == b"WEBP"
                else None
            )
            if not fmt:
                raise ValueError("Invalid thumbnail signature.")
            subprocess.run(
                [
                    adapters.executable("ffmpeg"),
                    "-nostdin",
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "pipe",
                    "-f",
                    fmt,
                    "-max_pixels",
                    str(4096 * 2304),
                    "-threads",
                    "1",
                    "-i",
                    "pipe:0",
                    "-frames:v",
                    "1",
                    "-threads",
                    "1",
                    str(path),
                ],
                input=raw,
                capture_output=True,
                check=True,
                timeout=15,
            )
            content = path.read_bytes()
        except FAILURES as exc:
            doc["warnings"].append(
                str(exc)
                if isinstance(exc, ValueError)
                else "Thumbnail retrieval or decoding failed."
            )
            return
        digest = hashlib.sha256(content).hexdigest()
        doc.update(media_source=doc["source"], media_mode="thumbnail", thumbnail={"sha256": digest})
        status["thumbnails"] = "ok"
        if args.frames:
            try:
                args.frames.mkdir(mode=0o700, parents=True, exist_ok=True)
                dest = args.frames / f"thumbnail-{args.item}-{digest[:16]}.png"
                try:
                    with dest.open("xb") as f:
                        f.write(content)
                except FileExistsError:
                    if (
                        dest.is_symlink()
                        or not dest.is_file()
                        or dest.stat().st_size != len(content)
                        or dest.read_bytes() != content
                    ):
                        raise
                doc["thumbnail"]["path"] = str(dest)
                status["frames"] = "ok"
            except OSError:
                status["frames"] = "failed"
                doc["warnings"].append("Thumbnail export failed.")
        if args.ocr:
            try:
                doc["ocr"] = adapters.ocr(str(path))
                status["ocr"] = "ok" if doc["ocr"] else "empty"
            except FAILURES:
                status["ocr"] = "failed"
                doc["warnings"].append("Thumbnail OCR failed. Check the local model and runtime.")
