"""Extract only the requested public item, never a recommended post."""

from datetime import datetime, timezone
from html.parser import HTMLParser
import json
import re
from urllib.parse import urljoin, urlsplit, parse_qs

SITES = {"www.tiktok.com", "www.youtube.com", "www.instagram.com", "www.reddit.com"}


def identity(url):
    u = urlsplit(url)
    if (
        u.scheme == "https"
        and u.netloc == "youtu.be"
        and not u.fragment
        and (m := re.fullmatch(r"/([a-zA-Z0-9_-]{11})/?", u.path))
    ):
        return "youtube", m[1]
    if u.scheme != "https" or u.netloc not in SITES or u.fragment:
        raise ValueError("use a canonical public post URL")
    if u.hostname == "www.youtube.com" and (
        m := re.fullmatch(r"/(?:shorts|embed|live)/([a-zA-Z0-9_-]{11})/?", u.path)
    ):
        return "youtube", m[1]
    if u.hostname == "www.youtube.com" and u.path == "/watch":
        query = parse_qs(u.query, keep_blank_values=True)
        ids = query.get("v", [])
        if len(ids) == 1 and re.fullmatch(r"[a-zA-Z0-9_-]{11}", ids[0]):
            return "youtube", ids[0]
    elif u.hostname == "www.tiktok.com":
        m = re.fullmatch(r"/@([\w.-]+)/video/([0-9]+)/?", u.path)
        if m:
            return "tiktok", m[2], m[1].casefold()
    elif u.hostname == "www.instagram.com":
        m = re.fullmatch(r"/(?:[a-zA-Z0-9_.]+/)?(?:reel|p)/([A-Za-z0-9_-]+)/?", u.path)
        if m:
            return "instagram", m[1]
    elif u.hostname == "www.reddit.com":
        m = re.fullmatch(r"/r/([\w.-]+)/comments/([a-zA-Z0-9]+)(?:/[^/]*)*/?", u.path)
        if m:
            return "reddit", m[2].lower(), m[1].casefold()
    raise ValueError("unsupported public post URL")


def get(obj, *keys):
    for key in keys:
        if not isinstance(obj, dict):
            return None
        obj = obj.get(key)
    return obj


def array(value):
    return value if isinstance(value, list) else []


def string(value):
    return value if isinstance(value, str) else ""


def integer(value):
    if re.fullmatch(r"[0-9]{1,19}", str(value)):
        return int(value)
    return None


def date(value):
    try:
        if (n := integer(value)) is not None:
            return datetime.fromtimestamp(n / 1000 if n >= 10**12 else n, timezone.utc).isoformat()
        return datetime.fromisoformat(value).isoformat()
    except (ValueError, TypeError, OSError, OverflowError):
        return None


def counts(**metrics):
    return {key: n for key, raw in metrics.items() if (n := integer(raw)) is not None}


class Page(HTMLParser):
    def __init__(self):
        super().__init__()
        self.meta = {}
        self.canonicals = []
        self.scripts = []
        self.script = None
        self.reddit = []
        self.parents = []
        self.tags = []

    def handle_starttag(self, name, attrs):
        a = dict(attrs)
        if name == "meta" and a.get("content"):
            for key in ("name", "property", "itemprop"):
                if key in a:
                    self.meta[a[key]] = a["content"]
        if name == "link" and a.get("rel") == "canonical" and a.get("href"):
            self.canonicals.append(a["href"])
        if name == "script":
            self.script = a
        if name in ("shreddit-post", "shreddit-comment"):
            parent = self.parents[-1]["attrs"].get("thingid") if self.parents else None
            row = dict(attrs=a, post=name == "shreddit-post", parent=parent, chunks=[], body=None)
            self.parents.append(row)
            self.reddit.append(row)
        if self.parents and a.get("slot") in ("comment", "text-body"):
            self.parents[-1]["body"] = (name, len(self.tags))
        if self.parents and name not in (
            "br",
            "img",
            "input",
            "hr",
            "source",
            "link",
            "meta",
            "wbr",
        ):
            self.tags.append(name)

    def handle_endtag(self, name):
        if name == "script":
            self.script = None
        if self.parents and self.tags and self.tags[-1] == name:
            self.tags.pop()
            if self.parents[-1]["body"] == (name, len(self.tags)):
                self.parents[-1]["body"] = None
        if name in ("shreddit-post", "shreddit-comment") and self.parents:
            self.parents.pop()

    def handle_data(self, data):
        if self.script is not None:
            self.scripts.append((self.script, data))
        elif self.parents and self.parents[-1]["body"] is not None and data.strip():
            self.parents[-1]["chunks"].append(data.strip())

    def objects(self, name=None):
        for attrs, raw in self.scripts:
            if name:
                m = re.search(r"(?<![\w$])" + name + r'["\x27\]]*\s*=\s*', raw)
                if not m:
                    continue
                raw = raw[m.end() :]
            elif (
                attrs.get("id")
                not in {
                    "__UNIVERSAL_DATA_FOR_REHYDRATION__",
                    "SIGI_STATE",
                    "__NEXT_DATA__",
                }
                and attrs.get("type") not in {"application/json", "application/ld+json"}
                and "data-sjs" not in attrs
            ):
                continue
            try:
                value, _ = json.JSONDecoder().raw_decode(raw.lstrip())
            except (ValueError, RecursionError):
                continue
            if isinstance(value, dict):
                yield value


def embedded_comments(rows, video_id, limit):
    out, seen = [], set()

    def visit(items, parent=None, depth=0):
        if depth > 12:
            return
        for row in array(items):
            if len(out) >= limit:
                return
            row = get(row, "node") or row
            if not isinstance(row, dict) or str(row.get("aweme_id", video_id)) != video_id:
                continue
            key = str(row.get("cid") or row.get("id") or row.get("pk") or "")
            text = string(row.get("text"))
            if not key or not text or key in seen:
                continue
            seen.add(key)
            owner = row.get("user") or row.get("owner") or {}
            author = get(owner, "uniqueId") or get(owner, "unique_id") or get(owner, "username")
            reply = row.get("reply_id") or row.get("parent_id")
            out.append(
                dict(
                    id=key,
                    parent_id=parent or (str(reply) if reply and str(reply) != "0" else None),
                    text=text,
                    author=string(author) or string(row.get("author")) or None,
                )
            )
            visit(
                row.get("reply_comment")
                or row.get("replies")
                or get(row, "edge_threaded_comments", "edges"),
                key,
                depth + 1,
            )

    visit(rows)
    return out


def tiktok(page, doc, key, limit, media=None):
    for data in page.objects():
        detail = get(data, "__DEFAULT_SCOPE__", "webapp.video-detail")
        item = (
            get(detail, "itemInfo", "itemStruct")
            or get(data, "props", "pageProps", "itemInfo", "itemStruct")
            or get(data, "ItemModule", key[1])
            or get(data, "itemStruct")
        )
        if not isinstance(item, dict):
            continue
        author = get(item, "author", "uniqueId") or string(item.get("author"))
        if str(item.get("id")) != key[1] or string(author).casefold() != key[2]:
            raise ValueError("TikTok author or item mismatch")
        doc.update(
            author="@" + author,
            description=string(item.get("desc")),
            language=string(item.get("textLanguage")) or None,
            published_at=date(item.get("createTime")),
        )
        if media is not None and not (item.get("privateItem") or item.get("secret")):
            from media_pipeline import media_link

            video = item.get("video") or {}
            import resources

            entry = resources.item(get(video, "duration"))
            media["items"] = [entry]
            for field in ("cover", "originCover"):
                resources.add(entry, key, "thumbnail", get(video, field))
            for name in ("playAddr", "downloadAddr"):
                link = get(video, name)
                if media_link(link):
                    media.update(url=link, duration=integer(get(video, "duration")))
                    break
        for dst, src in (
            ("views", "playCount"),
            ("likes", "diggCount"),
            ("shares", "shareCount"),
            ("saves", "collectCount"),
            ("comments", "commentCount"),
        ):
            for field in ("statsV2", "stats"):
                n = integer(get(item, field, src))
                if n is not None:
                    doc["metrics"][dst] = n
                    break
        for group in array(item.get("stickersOnItem")):
            for line in array(get(group, "stickerText")):
                if string(line).strip():
                    doc["stickers"].append(line)
        for obj in array(item.get("textExtra")):
            if tag := string(get(obj, "hashtagName")):
                doc["hashtags"].append(tag)
            if name := string(get(obj, "userUniqueId")):
                doc["mentions"].append(name)
        for obj in array(get(item, "video", "subtitleInfos")):
            if isinstance(obj, dict):
                doc["tracks"].append(
                    dict(
                        language=string(obj.get("LanguageCodeName")),
                        kind=string(obj.get("Source")),
                        format=string(obj.get("Format")),
                        url=string(obj.get("Url") or obj.get("URL") or obj.get("url")) or None,
                    )
                )
        if limit:
            doc["comments"] = embedded_comments(
                item.get("comments") or get(detail, "comments"), key[1], limit
            )
        return True
    return False


def yt_text(obj):
    return string(get(obj, "simpleText")) or "".join(
        string(get(x, "text")) for x in array(get(obj, "runs"))
    )


def youtube(page, doc, key, limit, media=None):
    for player in page.objects("ytInitialPlayerResponse"):
        item = player.get("videoDetails")
        if not isinstance(item, dict):
            continue
        if item.get("videoId") != key[1]:
            raise ValueError("YouTube item mismatch")
        if media is not None:
            import resources

            resources.youtube(player, key, media)
        micro = get(player, "microformat", "playerMicroformatRenderer")
        doc.update(
            author=string(item.get("author")) or None,
            title=string(item.get("title")),
            description=string(item.get("shortDescription")),
            metrics=counts(views=item.get("viewCount")),
            published_at=date(get(micro, "publishDate") or page.meta.get("datePublished")),
        )
        for obj in array(
            get(player, "captions", "playerCaptionsTracklistRenderer", "captionTracks")
        ):
            if isinstance(obj, dict):
                doc["tracks"].append(
                    dict(
                        language=string(obj.get("languageCode")),
                        kind=string(obj.get("kind")) or "provided",
                        format="timedtext",
                        url=string(obj.get("baseUrl")) or None,
                    )
                )
        from youtube_data import embedded_transcript, watch_data

        for initial in page.objects("ytInitialData"):
            if get(initial, "currentVideoEndpoint", "watchEndpoint", "videoId") == key[1]:
                watch_data(initial, doc, limit)
                if track := embedded_transcript(initial):
                    doc["tracks"].insert(0, track)
                break
        return True
    return False


def instagram(page, doc, key, limit, media=None):
    from instagram_data import find_post

    item, comments = find_post(page, key[1])
    if item is None:
        return False
    if media is not None:
        import resources

        resources.instagram(item, key, media, doc["warnings"])
    edges = array(get(item, "edge_media_to_caption", "edges"))
    doc.update(
        author=string(get(item, "owner", "username") or get(item, "user", "username")) or None,
        description=string(get(edges[0], "node", "text"))
        if edges
        else string(get(item, "caption", "text")),
        published_at=date(item.get("taken_at_timestamp", item.get("taken_at"))),
        metrics=counts(
            views=item.get("video_view_count", item.get("view_count", item.get("play_count"))),
            likes=item.get("like_count", get(item, "edge_media_preview_like", "count")),
            comments=item.get("comment_count", get(item, "edge_media_to_parent_comment", "count")),
        ),
    )
    doc["comments"] = embedded_comments(
        comments
        or get(item, "edge_media_to_parent_comment", "edges")
        or item.get("preview_comments"),
        key[1],
        limit,
    )
    return True


def reddit(page, doc, key, limit):
    found = False
    for row in page.reddit:
        a = row["attrs"]
        href = urljoin("https://www.reddit.com/", a.get("permalink") or "")
        try:
            if identity(href) != key:
                continue
        except ValueError:
            continue
        text = " ".join(row["chunks"])
        if row["post"]:
            found = True
            doc.update(
                title=a.get("post-title"),
                author=a.get("author"),
                description=text,
                published_at=date(a.get("created-timestamp")),
                metrics=counts(comments=a.get("comment-count"), score=a.get("score")),
            )
        elif text and len(doc["comments"]) < limit:
            parent = a.get("parentid") or row["parent"]
            doc["comments"].append(
                dict(
                    id=a.get("thingid") or urlsplit(href).path.rstrip("/").split("/")[-1],
                    parent_id=parent,
                    author=a.get("author"),
                    text=text,
                )
            )
    return found


def parse_page(url, html, *, comments=False, max_comments=100, media=None):
    if len(html) > 6 * 1024**2 or not 1 <= max_comments <= 500:
        raise ValueError("input outside limits")
    key = identity(url)
    page = Page()
    page.feed(html)
    page.close()
    canonical = page.canonicals + ([page.meta["og:url"]] if "og:url" in page.meta else [])
    if any(identity(urljoin(url, other)) != key for other in canonical):
        raise ValueError("canonical identity mismatch")
    if key[0] == "youtube" and page.meta.get("videoId", key[1]) != key[1]:
        raise ValueError("YouTube video ID mismatch")
    doc = dict(
        platform=key[0],
        post_id=key[1],
        title=page.meta.get("og:title"),
        author=None,
        published_at=None,
        description="",
        language=None,
        metrics={},
        stickers=[],
        hashtags=[],
        mentions=[],
        tracks=[],
        comments=[],
        warnings=[],
    )
    parser = {"youtube": youtube, "tiktok": tiktok, "instagram": instagram, "reddit": reddit}[
        key[0]
    ]
    options = {"media": media} if key[0] != "reddit" else {}
    if not parser(page, doc, key, max_comments if comments else 0, **options):
        matched = canonical or (key[0] == "youtube" and page.meta.get("videoId") == key[1])
        if not matched or not page.meta.get("og:description") or key[0] == "reddit":
            raise ValueError("no matching public item")
        doc.update(
            description=page.meta["og:description"],
            author=page.meta.get("author"),
            published_at=date(page.meta.get("article:published_time")),
        )
        if media is not None and key[0] in ("instagram", "youtube"):
            import resources

            resources.preview(page, key, media)
        doc["warnings"].append("Open Graph preview only. Description may be incomplete.")
    for label, marker in [("hashtags", "#"), ("mentions", "@")]:
        terms = re.findall(
            r"(?<![\w.])" + marker + (r"([\w.]+)" if marker == "@" else r"(\w+)"),
            doc["description"],
        )
        doc[label] = list(dict.fromkeys(doc[label] + [t.rstrip(".") for t in terms]))
    return doc
