"""Public timed text. No media downloads, browser, or network client."""

import html
import json
import re
import xml.etree.ElementTree as ET

STAMP = re.compile(r"(?:(\d{1,3}):)?([0-5]\d):([0-5]\d)[.,](\d{3})")
CUE = re.compile(r"(\S+)\s+-->\s+(\S+)")


def stamp(raw):
    match = STAMP.fullmatch(raw)
    if not match:
        raise ValueError("invalid cue timestamp")
    h, m, s, ms = (int(v or 0) for v in match.groups())
    return ((h * 60 + m) * 60 + s) * 1000 + ms


def timed_text(body):
    body = body.lstrip("\ufeff \n\t\r").replace("\r\n", "\n").replace("\r", "\n")
    if len(body) > 6 * 1024 * 1024:
        raise ValueError("subtitle track too large")
    if body.startswith("{"):
        data = json.loads(body)
        if "utterances" in data:  # TikTok creator_caption, timestamps in ms
            if not isinstance(data["utterances"], list) or len(data["utterances"]) > 20000:
                raise ValueError("invalid creator captions")
            for item in data["utterances"]:
                start, end = item["start_time"], item["end_time"]
                if (
                    type(start) is not int
                    or type(end) is not int
                    or not isinstance(item["text"], str)
                ):
                    raise ValueError("invalid creator cue")
                yield start, end, item["text"]
            return
        for item in data["events"]:  # YouTube JSON3
            if item.get("segs"):
                start = int(item["tStartMs"])
                yield (
                    start,
                    start + int(item["dDurationMs"]),
                    "".join(s.get("utf8", "") for s in item["segs"]),
                )
    elif body.startswith("<"):
        if "<!" in body:
            raise ValueError("XML declarations with entities or DTDs are not allowed")
        for el in ET.fromstring(body).iter():
            if el.tag == "text":
                start = round(float(el.attrib["start"]) * 1000)
                duration = round(float(el.attrib["dur"]) * 1000)
            elif el.tag == "p" and "t" in el.attrib:
                start, duration = int(el.attrib["t"]), int(el.attrib["d"])
            else:
                continue
            yield start, start + duration, html.unescape("".join(el.itertext()))
    else:  # WebVTT / SRT
        for block in re.split(r"\n[ \t]*\n+", body):
            lines = block.splitlines()
            if not lines or lines[0].startswith(("NOTE", "STYLE", "REGION", "WEBVTT")):
                continue
            for i, line in enumerate(lines[:2]):
                if match := CUE.match(line):
                    text = re.sub(r"<[^>\n]{1,256}>", "", "\n".join(lines[i + 1 :]))
                    yield stamp(match[1]), stamp(match[2]), html.unescape(text)
                    break


def parse_captions(body):
    result = []
    try:
        for start, end, text in timed_text(body):
            if not text.strip():
                continue
            if not 0 <= start < end <= 604800000 or len(result) >= 20000:
                raise ValueError("invalid subtitle bounds")
            result.append(dict(text=text.strip(), start_ms=start, end_ms=end))
    except (ET.ParseError, KeyError, TypeError, AttributeError, OverflowError, RecursionError) as e:
        raise ValueError("invalid timed text") from e
    if not result:
        raise ValueError("no readable subtitle cues")
    return result


def select_track(tracks, lang):
    def rank(track):
        language = (track.get("language") or "").casefold().replace("_", "-")
        requested = (lang or "").casefold().replace("_", "-")
        return (
            language != requested if requested else False,
            (track.get("kind") or "").lower() in {"mt", "translated"},
            (track.get("kind") or "").lower() == "asr",
        )

    def primary(tag):
        code = re.split("[-_]", (tag or "").casefold())[0]
        return {
            "spa": "es",
            "eng": "en",
            "jpn": "ja",
            "fra": "fr",
            "ita": "it",
            "por": "pt",
            "deu": "de",
            "zho": "zh",
        }.get(code, code)

    candidates = (
        t
        for t in tracks
        if t.get("url") and (not lang or primary(t.get("language")) == primary(lang))
    )
    return min(candidates, key=rank, default=None)
