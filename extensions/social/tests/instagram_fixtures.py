"""Synthetic public Instagram page and independent DASH tracks."""

import json

IGVIDEO = "https://scontent.fbcdn.net/movie.mp4?token=PRIVATE"
AUDIO = "https://audio.cdninstagram.com/track.m4a?token=PRIVATE&expires=1000"
DASH = f"""<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static">
<Period>
<AdaptationSet mimeType="audio/mp4"><Representation bandwidth="64000">
<BaseURL>{AUDIO.replace("&", "&amp;")}</BaseURL>
<SegmentBase indexRange="500-899"><Initialization range="0-499"/></SegmentBase>
</Representation></AdaptationSet>
<AdaptationSet contentType="video"><Representation mimeType="video/mp4" width="720" height="1280" bandwidth="400000">
<BaseURL>{IGVIDEO}</BaseURL>
</Representation></AdaptationSet>
</Period></MPD>"""


def polaris(**extra):
    post = dict(
        code="Demo",
        user=dict(username="Writer"),
        caption=dict(text="Café 東京"),
        taken_at=1700000000,
        video_duration=3.6,
        video_dash_manifest=DASH,
        media_type=2,
        like_count=0,
        play_count=17,
        comment_count=2,
    )
    post.update(extra)
    comments = dict(
        edges=[
            dict(node=dict(pk=511, text="One", user=dict(username="Someone"))),
            dict(node=dict(pk=512, text="Two", parent_id=511)),
        ]
    )
    return {"xig_polaris_media": dict(if_not_gated_logged_out=post, comments_connection=comments)}


def relay(*payloads):
    entries = [
        [
            "RelayPrefetchedStreamCache",
            "next",
            [],
            ["cache-key", {"__bbox": {"result": {"data": row}}}],
        ]
        for row in payloads
    ]
    data = {"require": [["ScheduledServerJS", "handle", [], [{"__bbox": {"require": entries}}]]]}
    return "<script data-sjs>" + json.dumps(data) + "</script>"
