"""Bounded catalogue of advertised resources. Keep delivery URLs out of public summaries."""

import math
from urllib.parse import urlsplit
from social_pages import array, get, integer, string

KIND = "pirgano.media.v2"
MAX_ITEMS = 20
MAX_VARIANTS = 64
KINDS = ("combined", "audio", "video", "thumbnail")


def allowed(key, kind, link):
    if (
        kind not in KINDS
        or not isinstance(link, str)
        or not link.isascii()
        or len(link) > 16384
        or any(ord(c) <= 32 or c == "\\" for c in link)
    ):
        return False
    try:
        u = urlsplit(link)
    except ValueError:
        return False
    host = u.hostname
    if (
        not host
        or u.scheme != "https"
        or u.netloc != host
        or u.fragment
        or any(x in (".", "..") for x in u.path.split("/"))
    ):
        return False
    if key[0] == "youtube":
        if kind == "thumbnail":
            return (
                host
                in (
                    "i.ytimg.com",
                    "i1.ytimg.com",
                    "i2.ytimg.com",
                    "i3.ytimg.com",
                    "i4.ytimg.com",
                    "img.youtube.com",
                )
                and u.path.startswith(
                    tuple(f"/{folder}/{key[1]}/" for folder in ("vi", "vi_webp", "vi_live"))
                )
                and u.path.endswith((".jpg", ".webp"))
            )
        return host.endswith(".googlevideo.com") and u.path == "/videoplayback" and bool(u.query)
    if key[0] == "instagram":
        endings = {
            "thumbnail": (".jpg", ".jpeg", ".png", ".webp"),
            "audio": (".mp4", ".m4a"),
            "combined": (".mp4",),
            "video": (".mp4",),
        }
        return host.endswith((".cdninstagram.com", ".fbcdn.net")) and u.path.endswith(endings[kind])
    if key[0] == "tiktok" and kind == "thumbnail":
        return (
            host.endswith((".tiktokcdn.com", ".tiktokcdn-eu.com", ".tiktokcdn-us.com"))
            and "/tos-" in u.path
            and "/video/" not in u.path
        )
    return False


def item(duration=None):
    if type(duration) is float and math.isfinite(duration):
        duration = math.ceil(duration)
    secs = integer(duration)
    return dict(duration=secs if secs and secs <= 604800 else None, variants=[])


def add(entry, key, kind, url, info=None):
    rows = entry["variants"]
    if (
        len(rows) >= MAX_VARIANTS
        or not allowed(key, kind, url)
        or any(row["url"] == url for row in rows)
    ):
        return
    row = dict(kind=kind, url=url)
    for field in ("width", "height", "bitrate"):
        n = integer(get(info, field))
        if n and n < 2**31:
            row[field] = n
    rows.append(row)


def youtube(player, key, media):
    details = player["videoDetails"]
    entry = item(details.get("lengthSeconds"))
    media["items"] = [entry]
    if get(player, "playabilityStatus", "status") != "OK" or details.get("isPrivate"):
        return
    for thumb in array(get(details, "thumbnail", "thumbnails")):
        add(entry, key, "thumbnail", get(thumb, "url"), thumb)
    embeddable = get(player, "playabilityStatus", "playableInEmbed")
    if type(embeddable) is bool:
        entry["embeddable"] = embeddable
    if details.get("isLive") or get(player, "streamingData", "licenseInfos"):
        return
    heights = set()
    for group in ("formats", "adaptiveFormats"):
        for row in array(get(player, "streamingData", group)):
            height = integer(get(row, "height"))
            if height and height <= 16384:
                heights.add(height)
            if not isinstance(row, dict) or any(
                row.get(k) for k in ("signatureCipher", "cipher", "drmFamilies", "licenseInfos")
            ):
                continue
            mime = string(row.get("mimeType")).split(";")[0]
            if mime not in ("audio/mp4", "video/mp4", "audio/webm", "video/webm"):
                continue
            kind = (
                "audio"
                if mime.startswith("audio/")
                else "combined"
                if group == "formats"
                else "video"
            )
            add(entry, key, kind, row.get("url"), row)
    entry["player_heights"] = sorted(heights)[:64]
    if get(player, "streamingData", "serverAbrStreamingUrl"):
        entry["server_abr"] = True


def instagram(post, key, media, warnings):
    from instagram_data import dash_formats, private

    if private(post):
        media["items"] = [item()]
        return
    edges = array(get(post, "edge_sidecar_to_children", "edges"))
    children = [get(edge, "node") for edge in edges] or array(post.get("carousel_media")) or [post]
    media["items"] = []
    if len(children) > MAX_ITEMS:
        warnings.append("Only the first 20 carousel items were inspected.")
    for child in children[:MAX_ITEMS]:
        entry = item(get(child, "video_duration"))
        media["items"].append(entry)
        if not isinstance(child, dict) or private(child):
            continue
        if child.get("is_video") is False or child.get("media_type") == 1:
            entry["image"] = True
        add(entry, key, "thumbnail", child.get("display_url"), child.get("dimensions"))
        for name in ("thumbnail_src", "display_src"):
            add(entry, key, "thumbnail", child.get(name))
        for image in array(child.get("display_resources")) + array(
            child.get("thumbnail_resources")
        ):
            add(
                entry,
                key,
                "thumbnail",
                get(image, "src"),
                dict(width=get(image, "config_width"), height=get(image, "config_height")),
            )
        for image in array(get(child, "image_versions2", "candidates")):
            add(entry, key, "thumbnail", get(image, "url"), image)
        if (
            not entry.get("image")
            and child.get("can_download") is not False
            and post.get("can_download") is not False
        ):
            kind = "video" if child.get("has_audio") is False else "combined"
            for variant in array(child.get("video_versions")):
                add(
                    entry,
                    key,
                    "video" if get(variant, "has_audio") is False else kind,
                    get(variant, "url"),
                    variant,
                )
            add(entry, key, kind, child.get("video_url"), child.get("dimensions"))
            manifest = child.get("video_dash_manifest") or get(
                child, "dash_info", "video_dash_manifest"
            )
            if manifest:
                before = len(entry["variants"])
                for track, link, info in dash_formats(manifest):
                    if track == "audio" and kind == "video":
                        continue
                    add(entry, key, track, link, info)
                if len(entry["variants"]) == before:
                    warnings.append(
                        f"Item {len(media['items'])} has no additional supported standalone DASH files."
                    )


def preview(page, key, media):
    entry = item(page.meta.get("video:duration"))
    media["items"] = [entry]
    add(entry, key, "thumbnail", page.meta.get("og:image"))
    if key[0] == "instagram":
        add(
            entry,
            key,
            "combined",
            page.meta.get("og:video:secure_url") or page.meta.get("og:video"),
        )


def validated(key, rows):
    if not isinstance(rows, list) or not 1 <= len(rows) <= (
        MAX_ITEMS if key[0] == "instagram" else 1
    ):
        raise ValueError("Invalid resource list")
    for entry in rows:
        duration = get(entry, "duration")
        variants = get(entry, "variants")
        if (
            not isinstance(entry, dict)
            or not {"duration", "variants"} <= entry.keys()
            or entry.keys()
            - {"duration", "variants", "image", "embeddable", "player_heights", "server_abr"}
            or ("server_abr" in entry and (key[0] != "youtube" or entry["server_abr"] is not True))
            or (
                "player_heights" in entry
                and (
                    key[0] != "youtube"
                    or not isinstance(entry["player_heights"], list)
                    or len(entry["player_heights"]) > 64
                    or any(
                        type(n) is not int or not 1 <= n <= 16384 for n in entry["player_heights"]
                    )
                )
            )
            or ("image" in entry and (key[0] != "instagram" or entry["image"] is not True))
            or (
                "embeddable" in entry
                and (key[0] != "youtube" or type(entry["embeddable"]) is not bool)
            )
            or (duration is not None and (type(duration) is not int or not 1 <= duration <= 604800))
            or not isinstance(variants, list)
            or len(variants) > MAX_VARIANTS
        ):
            raise ValueError("Invalid resource item")
        for row in variants:
            if (
                not isinstance(row, dict)
                or (entry.get("image") and row.get("kind") != "thumbnail")
                or not allowed(key, row.get("kind"), row.get("url"))
                or row.keys() - {"kind", "url", "width", "height", "bitrate"}
                or any(
                    type(v) is not int or not 0 < v < 2**31
                    for k, v in row.items()
                    if k not in ("kind", "url")
                )
            ):
                raise ValueError("Invalid media variant or host")
    return rows


def summary(doc, media):
    rows = media.get("items") or [item(media.get("duration"))]
    items = []
    for i, entry in enumerate(rows, 1):
        variants = [{k: v for k, v in row.items() if k != "url"} for row in entry["variants"]]
        if doc["platform"] == "tiktok" and media.get("url"):
            variants.append({"kind": "combined"})
        kinds = {v["kind"] for v in variants}
        items.append(
            dict(
                item=i,
                image=entry.get("image", False),
                embeddable=entry.get("embeddable"),
                player_heights=entry.get("player_heights", []),
                server_abr=entry.get("server_abr", False),
                duration=entry["duration"],
                variants=variants,
                audio=bool(kinds & {"combined", "audio"}),
                video=bool(kinds & {"combined", "video"}),
                thumbnails="thumbnail" in kinds,
            )
        )
    available = {k: any(row[k] for row in items) for k in ("video", "audio", "thumbnails")}
    available.update(
        description=bool(doc.get("description")),
        subtitles=bool(doc.get("tracks") or doc.get("subtitles")),
    )
    return dict(
        platform=doc["platform"],
        source=doc["source"],
        duration=items[0]["duration"] if len(items) == 1 else None,
        available=available,
        items=items,
        languages=sorted({t["language"] for t in doc.get("tracks", []) if t.get("language")}),
        availability="advertised",
        default_item=media.get("default_item", 1),
    )


def choose(entry, kind, quality):
    rows = [row for row in entry["variants"] if row["kind"] == kind]
    if not rows:
        return None

    def score(row):
        return (row.get("height", 0), row.get("width", 0), row.get("bitrate", 0))

    if quality == "low":
        return min(rows, key=score)
    if quality == "auto" and kind in ("video", "combined"):
        within = [row for row in rows if 0 < row.get("height", 0) <= 720]
        return max(within, key=score) if within else min(rows, key=score)
    return max(rows, key=score)
