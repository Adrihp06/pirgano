"""Read only the watch page's own controls and comment sections."""

import re
from social_pages import array, counts, get, integer, string, yt_text


def exact_count(label):
    """Reject compact and rounded counts, including localized K/M equivalents."""
    if not isinstance(label, str):
        return None
    numbers = re.findall(r"[0-9]+(?:[.,\s][0-9]+)*", label)
    if len(numbers) != 1:
        return None
    raw = numbers[0]
    # Compact displays can say "1.2K" or "1 mil". Only use a localized
    # count with explicit surrounding text from a full accessibility label.
    if re.search(r"\d\s*(?:[kmb]\b|mil\b|million|万|億|千)", label, re.I):
        return None
    if re.fullmatch(r"[0-9]{1,3}(?:[.,\s][0-9]{3})+", raw):
        raw = re.sub(r"[.,\s]", "", raw)
    return integer(raw)


def likes(primary):
    for button in array(get(primary, "videoActions", "menuRenderer", "topLevelButtons")):
        like = get(
            button,
            "segmentedLikeDislikeButtonViewModel",
            "likeButtonViewModel",
            "likeButtonViewModel",
            "toggleButtonViewModel",
            "toggleButtonViewModel",
            "defaultButtonViewModel",
            "buttonViewModel",
        )
        label = get(like, "accessibilityText")
        if not like:
            like = get(
                button, "segmentedLikeDislikeButtonRenderer", "likeButton", "toggleButtonRenderer"
            )
            label = get(like, "defaultText", "accessibility", "accessibilityData", "label")
        n = exact_count(label)
        if n is not None:
            return n
        n = integer(get(like, "title") or yt_text(get(like, "defaultText")))
        if n is not None:
            return n
    return None


def watch_data(initial, doc, limit):
    rows = array(
        get(initial, "contents", "twoColumnWatchNextResults", "results", "results", "contents")
    )
    sections = []
    for row in rows:
        primary = get(row, "videoPrimaryInfoRenderer")
        if primary:
            doc["metrics"].update(counts(likes=likes(primary)))
        detail = get(row, "videoSecondaryInfoRenderer")
        body = string(get(detail, "attributedDescription", "content")) or yt_text(
            get(detail, "description")
        )
        if body.startswith(doc["description"]) and len(body) > len(doc["description"]):
            doc["description"] = body
        section = get(row, "itemSectionRenderer")
        if not section:
            continue
        header = get(section, "header", "commentsHeaderRenderer")
        if (
            header
            or get(section, "sectionIdentifier") == "comment-item-section"
            or get(section, "targetId") == "comments-section"
        ):
            sections.append(section)
            doc["metrics"].update(counts(comments=exact_count(yt_text(get(header, "countText")))))
    if not limit:
        return
    if "commentThreadRenderer" in initial:
        sections.append(initial)
    for panel in array(initial.get("engagementPanels")):
        wrapper = get(panel, "engagementPanelSectionListRenderer")
        if get(wrapper, "targetId") == "engagement-panel-comments-section":
            sections.append(get(wrapper, "content"))
    entities = {}
    for mutation in array(get(initial, "frameworkUpdates", "entityBatchUpdate", "mutations")):
        payload = get(mutation, "payload", "commentEntityPayload")
        key = string(get(payload, "key") or get(mutation, "entityKey"))
        if key:
            entities[key] = payload
    comments(sections, entities, limit, doc["comments"])


def comments(sections, entities, limit, out):
    seen = set()
    stack = [(sections, None)]
    while stack and len(out) < limit:
        obj, parent = stack.pop()
        if isinstance(obj, list):
            stack.extend((v, parent) for v in reversed(obj))
            continue
        if not isinstance(obj, dict):
            continue
        thread = obj.get("commentThreadRenderer")
        if isinstance(thread, dict):
            root = thread.get("comment") or thread.get("commentViewModel")
            root_id = get(root, "commentRenderer", "commentId") or get(
                root, "commentViewModel", "commentId"
            )
            if string(root_id):
                stack.append((thread.get("replies"), root_id))
            stack.append((root, None))
            continue
        if isinstance(old := obj.get("commentRenderer"), dict):
            cid = string(old.get("commentId"))
            text = yt_text(old.get("contentText"))
            author = yt_text(old.get("authorText"))
        elif isinstance(view := obj.get("commentViewModel"), dict):
            cid = string(view.get("commentId"))
            entity = entities.get(string(view.get("commentKey")))
            if get(entity, "properties", "commentId") != cid:
                continue
            text = string(get(entity, "properties", "content", "content"))
            author = string(get(entity, "author", "displayName"))
        else:
            for field in (
                "contents",
                "itemSectionRenderer",
                "sectionListRenderer",
                "commentRepliesRenderer",
            ):
                if field in obj:
                    stack.append((obj[field], parent))
            continue
        if text.strip() and cid and cid not in seen:
            seen.add(cid)
            out.append(dict(id=cid, parent_id=parent, text=text, author=author or None))


def embedded_transcript(initial):
    """Use only cues already present in the transcript panel of this watch page."""
    for panel in array(initial.get("engagementPanels")):
        wrapper = get(panel, "engagementPanelSectionListRenderer")
        if get(wrapper, "targetId") != "engagement-panel-searchable-transcript":
            continue
        renderer = get(
            wrapper, "content", "transcriptRenderer", "content", "transcriptSearchPanelRenderer"
        )
        segments = array(get(renderer, "body", "transcriptSegmentListRenderer", "initialSegments"))
        if not segments or len(segments) > 20000:
            continue
        cues = []
        for row in segments:
            segment = get(row, "transcriptSegmentRenderer")
            if not isinstance(segment, dict):
                continue
            start = integer(segment.get("startMs"))
            end = integer(segment.get("endMs"))
            text = yt_text(segment.get("snippet")).strip()
            if start is None or end is None or not 0 <= start < end <= 604800000:
                continue
            if text:
                cues.append(dict(text=text, start_ms=start, end_ms=end))
        if cues:
            # The panel may show translated text. Never infer the language from
            # the video's default audio or a different caption track.
            return dict(language="", kind="embedded", format="youtube_panel", cues=cues)
