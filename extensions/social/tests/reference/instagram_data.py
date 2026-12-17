"""Read the public post from Instagram JSON and static single-file DASH manifests."""

import re
from xml.etree import ElementTree

from social_pages import array, get


def relay_data(obj):
    """Descend only through the require/bbox envelope, never into recommendations."""
    pending = [(obj, False, 0)]
    visited = 0
    while pending:
        node, relay, depth = pending.pop()
        visited += 1
        if visited > 50000 or depth > 24:
            raise ValueError("Instagram prefetch exceeds structural limits")
        if isinstance(node, dict):
            if relay:
                data = get(node, "result", "data")
                if isinstance(data, dict):
                    yield data
            for key in ("require", "__bbox"):
                if key in node:
                    pending.append((node[key], relay, depth + 1))
        elif isinstance(node, list):
            relay = relay or bool(node and node[0] == "RelayPrefetchedStreamCache")
            for child in reversed(node):
                if isinstance(child, (dict, list)):
                    if len(pending) > 50000:
                        raise ValueError("Instagram prefetch exceeds structural limits")
                    pending.append((child, relay, depth + 1))


def candidates(obj):
    for post in (get(obj, "graphql", "shortcode_media"), get(obj, "data", "xdt_shortcode_media")):
        if isinstance(post, dict):
            yield post, None
    for post in array(obj.get("items")):
        if isinstance(post, dict):
            yield post, None
    for data in (obj, obj.get("data")):
        if isinstance(data, dict) and "xig_polaris_media" in data:
            yield from polaris(data)
    for data in relay_data(obj):
        if "xig_polaris_media" in data:
            yield from polaris(data)
        elif isinstance(data.get("xdt_shortcode_media"), dict):
            yield data["xdt_shortcode_media"], None


def polaris(data):
    wrapper = data["xig_polaris_media"]
    post = get(wrapper, "if_not_gated_logged_out")
    if not isinstance(post, dict):
        yield None, None
        return
    if private(wrapper):
        raise ValueError("Instagram post is restricted")
    if wrapper.get("can_download") is False:
        post = dict(post, can_download=False)
    yield post, get(wrapper, "comments_connection", "edges")


def private(post):
    return any(
        get(post, *path)
        for path in (
            ("is_private",),
            ("user", "is_private"),
            ("owner", "is_private"),
            ("is_gated",),
        )
    )


def find_post(page, code):
    mismatch = gated = False
    selected = None
    for obj in page.objects():
        for post, comments in candidates(obj):
            if post is None:
                gated = True
                continue
            ids = [post[k] for k in ("shortcode", "code") if k in post]
            if not ids or any(value != code for value in ids):
                mismatch = True
                continue
            if private(post):
                raise ValueError("Instagram post is restricted")
            if selected is None or post.get("can_download") is False:
                selected = post, comments
    if gated:
        raise ValueError("Instagram did not expose a public item")
    if selected:
        return selected
    if mismatch:
        raise ValueError("Instagram shortcode mismatch")
    return None, None


def dash_formats(xml):
    """Return only independent MP4 files. Never ask FFmpeg to open the XML."""
    if not isinstance(xml, str) or len(xml) > 512 * 1024 or "<!" in xml:
        return
    try:
        root = ElementTree.fromstring(xml)
    except (ElementTree.ParseError, ValueError, LookupError):
        return
    if (
        root.tag not in ("MPD", "{urn:mpeg:dash:schema:mpd:2011}MPD")
        or root.get("type", "static") != "static"
    ):
        return
    ns = root.tag[:-3]
    for i, node in enumerate(root.iter()):
        tag = node.tag.rsplit("}", 1)[-1]
        if (
            i >= 4096
            or tag
            in (
                "ContentProtection",
                "SegmentTemplate",
                "SegmentList",
                "SegmentURL",
                "Location",
                "UTCTiming",
            )
            or any(k.rsplit("}", 1)[-1] in ("href", "sourceURL") for k in node.attrib)
        ):
            return
    periods = root.findall(ns + "Period")
    if len(periods) != 1:
        return
    for group in periods[0].findall(ns + "AdaptationSet"):
        for rep in group.findall(ns + "Representation"):
            mime = rep.get("mimeType", group.get("mimeType", "")).lower()
            kind = {"video/mp4": "video", "audio/mp4": "audio"}.get(mime)
            urls = rep.findall(ns + "BaseURL")
            if not kind or len(urls) != 1 or not urls[0].text:
                continue
            content = rep.get("contentType", group.get("contentType", kind))
            codecs = rep.get("codecs", group.get("codecs", ""))
            if content != kind or "," in codecs or re.search(r"\$[^$]+\$", urls[0].text):
                continue
            yield (
                kind,
                urls[0].text.strip(),
                dict(
                    width=rep.get("width", group.get("width")),
                    height=rep.get("height", group.get("height")),
                    bitrate=rep.get("bandwidth"),
                ),
            )
