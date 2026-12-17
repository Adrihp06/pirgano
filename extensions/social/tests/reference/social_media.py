"""Bounded local frame sampling and audio decoding. No network media inputs."""

import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

from adapters import executable

# Restrict demuxing to single-file containers. Never process playlists.
INPUT = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "mov,matroska,webm,ogg,wav,mp3,flac,aac,avi",
    "-v",
    "error",
]
MAX_SECONDS = 900
WIDTH = 96


def quality(pixels):
    """Estimate focus and exposure, plus a small perceptual fingerprint."""
    if len(pixels) != WIDTH * 54:
        raise ValueError("unexpected frame size")
    contrast = statistics.pstdev(pixels)
    clipped = sum(p < 12 or p > 243 for p in pixels) / len(pixels)
    edges = [
        abs(4 * pixels[i] - pixels[i - 1] - pixels[i + 1] - pixels[i - WIDTH] - pixels[i + WIDTH])
        for i in range(WIDTH, len(pixels) - WIDTH)
        if 0 < i % WIDTH < WIDTH - 1
    ]
    score = sum(edges) / len(edges) * min(1, contrast / 40) * (1 - clipped)
    # A grid of regional means also detects near duplicates after compression.
    signature = tuple(
        sum(sum(pixels[j : j + 8]) for j in range(k, k + WIDTH * 6, WIDTH)) / 48
        for row in range(0, len(pixels), WIDTH * 6)
        for k in range(row, row + WIDTH, 8)
    )
    return score, signature


def choose(candidates, limit):
    kept = []
    # Pick a representative per time window before filling remaining slots.
    duration = max((x["start_ms"] for x in candidates), default=0) + 1
    ranked = sorted(candidates, key=lambda x: -x["score"])

    def window(frame):
        return frame["start_ms"] * limit // duration

    def similar(frame, other):
        pairs = zip(frame["signature"], other["signature"])
        return sum(abs(a - b) for a, b in pairs) < 6 * len(frame["signature"])

    # If a window's sharpest frame is a duplicate, try the next best one
    # from that same window before taking another from an already covered scene.
    covered = set()
    for fill in (False, True):
        for frame in ranked:
            if frame["score"] < 0.1 or len(kept) == limit:
                break
            if not fill and window(frame) in covered:
                continue
            if any(similar(frame, other) for other in kept):
                continue
            kept.append(frame)
            covered.add(window(frame))
    return sorted(kept, key=lambda x: x["start_ms"])


def analyse_media(path, *, frame_dir=None, limit=8, ocr=None, transcribe=None, start=0, end=None):
    source = Path(path).resolve(strict=True)
    if not source.is_file() or source.stat().st_size > 1024**3 or not 1 <= limit <= 32:
        raise ValueError("supply a regular file up to 1 GiB and a limit in 1..32")
    data = {"frames": [], "ocr": [], "transcript": [], "warnings": []}
    info = subprocess.run(
        [
            executable("ffprobe"),
            *INPUT,
            "-show_entries",
            "format=duration:stream=codec_type,width,height",
            "-of",
            "json",
            str(source),
        ],
        capture_output=True,
        stdin=subprocess.DEVNULL,
        check=True,
        timeout=12,
    )
    meta = json.loads(info.stdout)
    duration = float(meta.get("format", {}).get("duration", 0))
    if not 0 < duration <= MAX_SECONDS:
        raise ValueError("expected media of known duration up to 15 minutes")
    duration = min(duration, end or MAX_SECONDS) - start
    if duration <= 0:
        raise ValueError("Interval starts outside the media")
    streams = meta.get("streams", [])
    video = next((s for s in streams if s["codec_type"] == "video"), None)
    if video and video.get("width", 0) * video.get("height", 0) > 4096 * 2304:
        raise ValueError("video resolution exceeds 4K limit")
    ffmpeg = executable("ffmpeg")
    deadline = time.monotonic() + 180

    def decode(before, after):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError("media time budget exceeded")
        return subprocess.run(
            [ffmpeg, "-nostdin", "-y", *INPUT, "-threads", "2", *before, "-i", str(source), *after],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            check=True,
            timeout=min(remaining, 45),
        ).stdout

    with tempfile.TemporaryDirectory(prefix="pirgano-media-") as tmp:
        if transcribe:
            if any(s["codec_type"] == "audio" for s in streams):
                wav = Path(tmp) / "audio.wav"
                decode(
                    ["-ss", str(start)],
                    [
                        "-map",
                        "0:a:0",
                        "-vn",
                        "-t",
                        str(duration),
                        "-ac",
                        "1",
                        "-ar",
                        "16000",
                        "-c:a",
                        "pcm_s16le",
                        str(wav),
                    ],
                )
                data["transcript"] = transcribe(str(wav))
            else:
                data["warnings"].append("No audio stream.")
        if not video:
            if frame_dir or ocr:
                data["warnings"].append("No video stream.")
            return data
        if transcribe and not (frame_dir or ocr):
            return data
        count = min(max(12, limit * 3), 48, max(1, math.ceil(duration * 2)))
        data["sampling"] = {"duration_ms": round(duration * 1000), "samples": count}

        def samples():
            for i in range(count):
                at = start * 1000 + round(i * duration * 1000 / count)
                png = Path(tmp) / f"{at}.png"
                pixels = decode(
                    ["-ss", f"{at / 1000:.3f}"],
                    [
                        "-map",
                        "0:v:0",
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=w='min(iw,1280)':h='min(ih,1280)':force_original_aspect_ratio=decrease",
                        "-threads",
                        "1",
                        str(png),
                        "-map",
                        "0:v:0",
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=96:54,format=gray",
                        "-threads",
                        "1",
                        "-f",
                        "rawvideo",
                        "pipe:1",
                    ],
                )
                if not pixels or not png.is_file():
                    continue
                yield at, png, pixels

        collect_frames(data, samples(), limit, frame_dir, ocr)
    return data


def collect_frames(data, samples, limit, frame_dir, ocr):
    candidates = []
    previous = {}
    for at, png, pixels in samples:
        score, fingerprint = quality(pixels)
        rows = ocr(str(png)) if ocr and score > 0 else []
        current = {}
        for row in rows:
            key = " ".join(row["text"].split())
            if not key or key in current:
                continue
            if key in previous:
                previous[key]["end_ms"] = at
                current[key] = previous[key]
            else:
                # Only assert observed instants. Do not invent display duration.
                item = dict(row, start_ms=at, end_ms=at)
                data["ocr"].append(item)
                current[key] = item
        previous = current
        candidates.append(
            dict(start_ms=at, png=png, score=score / (1 + len(rows)), signature=fingerprint)
        )
    if not candidates:
        raise ValueError("no decodable video frames")
    selected = choose(candidates, limit)
    if not selected:
        data["warnings"].append("No suitable distinct frames.")
    if frame_dir:
        Path(frame_dir).mkdir(mode=0o700, parents=True, exist_ok=True)
    for frame in selected:
        content = frame["png"].read_bytes()
        digest = hashlib.sha256(content).hexdigest()
        row = dict(start_ms=frame["start_ms"], sha256=digest, score=round(frame["score"], 3))
        if frame_dir:
            dest = Path(frame_dir) / f"frame-{row['start_ms']}-{digest[:12]}.png"
            try:
                with dest.open("xb") as out:
                    out.write(content)
            except FileExistsError:
                if (
                    dest.is_symlink()
                    or not dest.is_file()
                    or dest.stat().st_size != len(content)
                    or dest.read_bytes() != content
                ):
                    raise
            row["path"] = str(dest)
        data["frames"].append(row)
