# Optional social extraction (experimental in 0.3.0)

Use `pirgano extract` for one public post or a local media file. The ordinary
`search` command still returns small snippets. This extension adds a CLI only.
It keeps local files private and does not register MCP tools or change
the search profiles. Run without `--profile`.

## Run

The optional Rust binary includes the readers, SQLite FTS5 archive and browser
capture page. Copy the executable on its own and run `./pirgano extract --help`.
Media processing needs FFmpeg. Local file inspection also uses FFprobe.
The bundle contains no third-party executable, model or installer.
Build a separate archive with `bash scripts/package_social.sh` after the release
build below. On Windows run the packaging script in Git Bash. The archive
retains `pirgano.exe`. Worker discovery uses absolute PATH entries and the
platform's executable suffix, for example `ffmpeg.exe` on Windows.
For a five-platform test build, select `social_bundle` in the manual
[release workflow](../../docs/RELEASE.md). The optional archives are separate
from the default PyPI and npm packages.

Build from the repository root with

```sh
cargo build --locked --release -p pirgano --features social-extract
target/release/pirgano extract --help
```

The feature is off by default. Page extraction, subtitles, provenance and archive
queries run without Python. OCR and speech are optional external workers. The old
Python readers remain as regression references during migration. The native CLI
ignores `PIRGANO_SOCIAL_EXTENSION`.

## Public pages and offline copies

```sh
./pirgano extract "$URL" --comments --max-comments 50 --subtitles --language es
./pirgano extract "$URL" --html post.html --captions original.vtt --index research.sqlite3
./pirgano extract --index research.sqlite3 --search '八昌'
./pirgano extract --index research.sqlite3 --get "$URL"
```

Use the canonical HTTPS URL with the www host for offline HTML. Supported
routes include TikTok `/@handle/video/ID`, YouTube `/watch?v=ID`, Instagram
`/p/ID/` and `/reel/ID/`, and Reddit `/r/SUB/comments/ID/...`. Short YouTube
links are normalized by the live transport. Local HTML never initiates a request.

The parser checks post identity and retains the description available in the
payload. A preview is marked in warnings. Counts are sparse. A missing value is
unknown, while zero is a returned count. TikTok saves are the aggregate count
on the post. The extension cannot read a private saved collection.

Live reads share the search engine's robots policy, platform lock and cooldown.
Pages and subtitle tracks have a 6 MiB response limit. The direct reader uses no account, cookies, browser,
proxy service or third-party search API. Page extraction alone never requests the video.
A platform can refuse the page, hide data behind JavaScript, or return an
expired subtitle link. Only one selected public track is attempted. No signed
track URLs are included in output. The status of one track says nothing about
the availability of another. A `robots.txt unavailable` warning means the
reader stopped before requesting the track. A comment count can be present
even when the page contains no readable comment text.

On `v16-webapp.tiktokcdn-eu.com` and `v16-webapp-prime.tiktok.com`, the
extractor treats a plain 403 for `/robots.txt` as an unavailable policy
under [RFC 9309 §2.3.1.3](https://www.rfc-editor.org/rfc/rfc9309.html#section-2.3.1.3).
It checks again on the next read. An authentication challenge, Retry-After,
rate limit, server error or explicit disallow still stops the read. A 403
on the selected subtitle or video itself stops that request and starts
the platform cooldown. The reader never retries with a different identity.

For speech content, use `--subtitles --transcribe` together. If the selected
track is readable, Pírgano can return timed text even when the video file is
unavailable. Check `subtitle_source.kind` for platform-generated speech
recognition (`ASR`) or machine translation (`MT`). Check the words and
timestamps against the original before relying on names or prices.

`--captions FILE` accepts SRT, WebVTT, YouTube JSON3, TikTok
`creator_caption` JSON and timed XML. A language preference applies to track selection.

`--comments` reads embedded threads only, up to 100 comments by default
(maximum 500). It does not load replies behind interactive controls or paginate.
Alternatively, supply an authorized export using `--comments-file thread.json`.
Use the exact canonical source and an array of comments. Nested replies or
flat parent IDs work. Imported comments are labeled as supplied locally.

```json
{"source":"https://www.tiktok.com/@demo/video/1234","comments":[
  {"id":"1","author":"Ana","text":"First","replies":[{"id":"2","author":"Lee","text":"Reply"}]}
]}
```

## Evidence and storage

Cite `source`, the credited author when available, and the relevant evidence.
Each reference includes a JSON Pointer, zero-based Unicode code-point offsets
(end exclusive) and a SHA-256 of the UTF-8 excerpt. For example, take
`doc["description"][ref["start"]:ref["end"]]` for `/description`. Comments
keep their own authors and parent IDs. Time coordinates use milliseconds.
A hash checks that an excerpt is unchanged. It does not authenticate its author.

Only `--index FILE` saves extracted records. Use a private, dedicated SQLite
file. This archive is separate from the expiring `social_local` search cache.
Each extraction replaces the record for the same source, including any optional
fields. A later extraction without captions will replace older captions. Use
`--get` with the exact returned source to read the entire document. Search
matches passages, with a substring path for unsegmented Japanese text. Files
are unencrypted and kept until you remove them. They can include author names,
comments, absolute paths and local media references. Treat all text as untrusted.

## Resolve a post before transferring media

```sh
./pirgano extract "$URL" --capabilities
./pirgano extract "$URL" --resolve | ./pirgano extract - --thumbnails --ocr
./pirgano extract "$REEL" --resolve | ./pirgano extract - --item 2 --frames selected
./pirgano extract "$YOUTUBE_URL" --subtitles --language es --transcribe --start 10 --end 40
./pirgano extract "$YOUTUBE_URL" --audio-only
producer | ./pirgano extract - --media-source stdin --cite "$URL" --ocr
```

`--capabilities` reads the post or an existing handoff and returns a public
summary. It does not open a media URL, start FFmpeg or load a model.
`availability: "advertised"` means the page listed the resources. The host can
still refuse them. A blocked page is an error. For an offline inspection,
combine `--html FILE` with `--capabilities` and the matching post URL.

- YouTube watch, Shorts and youtu.be links map to a video ID. The resolver
  lists directly linked MP4 and WebM tracks and thumbnails for that ID.
  `player_heights` describes player resolutions. `available.video` indicates
  a supported direct link. A player may only advertise server-managed adaptive
  streaming (`server_abr`), protected formats or ciphered links. These are
  skipped. `embeddable` is the player flag if supplied. The optional
  YouTube tab mode below works independently of direct stream availability.
  Pírgano never generates playback tokens or runs a SABR client.
  The reader checks the matching watch panel for exact likes, comment counts,
  an extended description and embedded comment threads. Counts can be missing
  even when a button is visible. With `--subtitles`, an already embedded timed
  transcript takes precedence unless you specify a language. Its language is
  unknown. `--html page.html --subtitles` on YouTube reads only the local panel.
- Instagram Reels and posts require an exact, case-sensitive shortcode.
  The reader checks embedded JSON, including Relay/Polaris preloads, for the
  post, its author, caption, counts and any embedded comments. Carousels expose up to
  20 entries in order, including still images. Choose a one-based `--item`,
  otherwise the URL's `img_index` or item 1 is used. Each analysis processes
  one entry. A still uses the image decoder directly. For a video, use
  `--thumbnails` for the cover only. The reader accepts direct links and
  separate audio and video files from static, single-period DASH manifests
  with an absolute MP4 or M4A link per representation. It skips segmented,
  dynamic and protected manifests. It rejects private or gated posts and
  omits video and audio links when downloads are explicitly disabled.
  Instagram can block page access before any of these checks run.
- TikTok keeps the v1 handoff and adds covers when advertised.

For an authorized HTML copy of an Instagram post, use the matching public
URL without tracking parameters. Both examples work offline.

```sh
./pirgano extract "$REEL" --html post.html --capabilities
./pirgano extract "$REEL" --html post.html --resolve | ./pirgano extract - --capabilities
```

To analyze a video in the second carousel slot, replace the consumer after
the pipe with `./pirgano extract - --item 2 --frames selected`. That consumer
requests the selected media over the network, subject to the same host and
access checks as live posts. Links in saved HTML can expire. Only pipe
`--resolve` output to trusted processes because it may contain signed URLs.

`--quality auto` prefers the largest known height up to 720p for video,
then the smallest available variant if none fit. Use `low` or `high` for
a different preference. Combined video and audio share one transfer when
both are requested and a combined link exists. Separate tracks can use
two independent transfers. `--transcribe` prefers standalone audio when
no visual processing is requested. `--audio-only` implies transcription
and skips combined streams entirely. Available captions take precedence.

`--thumbnails` decodes one image (6 MiB input maximum) and reports the
SHA-256 of its PNG. Add `--frames DIR` to export or `--ocr` to read text.
Thumbnail evidence carries the image digest and item number without a
fabricated video timestamp. Each extra carousel item uses a separate
archive key ending in `#item=N` for `--get`. Citations keep the post URL.

`--start` and `--end` select whole seconds in the first 900 seconds, start
inclusive and end exclusive. The decoder may still need earlier bytes.
Evidence keeps source-relative times. Existing caption cues that overlap
the interval are returned whole. For external adapters pipe a sequential
container through `--media-source stdin`. Optional `--cite` associates a
canonical social URL supplied by the caller without fetching it.

## Chain and branch

Pass one JSON result to the next command with `-`. Search results use a
one-based `--pick` (default 1). A JSON object with an HTTPS `url` or `source`
also works. Only the search command uses the web profile.

```sh
./pirgano --profile web search "Hiroshima okonomiyaki" --provider tiktok --json |
  ./pirgano extract - --pick 1 --comments --subtitles --transcribe --ocr --frames selected
```

With a post URL, the same operation starts at `./pirgano extract "$URL"`.
The reader checks the TikTok ID and author, tries the selected subtitle
track if requested and resolves a playback link from the public item.
If subtitles suffice and no visual branch is requested, there is no video
transfer. Branches using the same media URL share one stream. The reader sends the same bytes to one FFmpeg process per requested
track (audio and video). OCR and frame selection share the same samples.
It never writes the original MP4. Temporary audio and sampled PNGs
are removed on exit. Only `--frames DIR` exports selected images.

To reuse the page without fetching it again, request a temporary handoff.
This Bash example indexes the text while a separate consumer analyses the
media. Keep media operations together to avoid a second video transfer.

```bash
./pirgano extract "$URL" --comments --subtitles --resolve |
  tee >(./pirgano extract - --index research.sqlite3 >/dev/null) |
  ./pirgano extract - --transcribe --ocr --frames selected
```

**Keep the output of `--resolve` private.** YouTube and Instagram use
`pirgano.media.v2` with temporary URLs in `resources[].variants[]`.
TikTok uses `pirgano.media.v1`. Its JSON
contains the post, canonical source, duration in seconds and a possibly
signed, expiring `media_url` (null when unavailable). Do not log, publish
or save that intermediate JSON. Only send it to trusted consumers.
Place comment and subtitle options on the producer. Consumers validate the
input, reject playback links in public fields (including HTML and percent
encoding), mark its origin as `pipeline` and rebuild evidence. The association
between a supplied link and the post cannot be authenticated. Final results
and the archive omit the temporary link. Cite the public source and author.

Direct streams must be sequentially readable, with limits of 128 MiB per transfer, 15 minutes and 4096 × 2304 pixels per frame. Sampling times
are approximate. The reader accepts only selected HTTPS delivery hosts for each platform,
checks robots rules at the media host and rejects redirects. Missing
links, access restrictions, expiry or incompatible MP4 layouts can prevent
decoding even when the page loads. Inspect `warnings` and `branches` on
every result. A requested branch reports `ok`, `empty`, `failed` or
`unavailable`. The transcript branch reports `subtitles` when existing
timed text suffices. A missing track is `empty`. If one decoder or model
fails, the other track can still produce results. A network failure
invalidates the incomplete stream while preserving the original page.
No rights to reuse third-party media are implied.

## Stream input modes

Use media you have permission to process. Choose at least one of
`--frames DIR`, `--transcribe` or `--ocr`. All modes share the local FFmpeg
decoders. Only the speech and OCR branches require local models.

```sh
./pirgano extract "$TIKTOK_URL" --media-source direct --subtitles --transcribe --frames selected
./pirgano extract https://interactive-examples.mdn.mozilla.net/media/cc0-videos/flower.mp4 --media-source direct --frames selected
producer | ./pirgano extract - --media-source stdin --duration 60 --frames selected
./pirgano extract "$TIKTOK_URL" --media-source browser --frames selected
./pirgano extract "$TIKTOK_URL" --media-source auto --allow-browser --subtitles --transcribe --ocr
```

- **auto** is the default. It takes social URLs, explicit public file URLs,
  search JSON and resolved posts. With `-` and media analysis alone it also
  recognises common binary headers (MP4 with initial ftyp, WebM, WAV, Ogg,
  FLAC, ID3). Use `stdin` to avoid guessing. Browser fallback requires
  `--allow-browser` and a canonical TikTok video or public YouTube watch page.
  Direct media takes priority. YouTube offers tab capture only if none of
  the requested media branches returned usable data and no branch reported
  a processing error. A working direct branch is never reprocessed.
- **direct** keeps the browser closed. TikTok, YouTube and Instagram posts
  can expose direct resources. Other sites can supply an explicit, public, unsigned HTTPS file URL
  ending in .mp4, .m4a, .webm, .wav, .mp3, .flac or .ogg. The URL becomes part
  of the output and any archive. Never supply secrets in the path. Query strings,
  credentials, IP literals, custom ports, redirects and TikTok delivery links
  are excluded from this file route. The Rust client pins public DNS results,
  checks robots.txt and limits transfers to 128 MiB. Search JSON and handoffs
  cannot select an arbitrary file host.
- **stdin** reads one binary stream from a producer of your choice. Its source
  is a fresh UUID per invocation. Use `--cite` to supply a public post citation instead. FFmpeg must be able to decode sequentially. Use WebM, fragmented
  MP4 or fast-start MP4. Playlists and files requiring backward seeks are
  unsupported. No external URLs are opened by the decoder.
- **browser on TikTok** opens an ephemeral loopback page with the official TikTok player
  for a canonical `https://www.tiktok.com/@handle/video/ID`. Use desktop
  Chromium, click **Share this tab**, select **This Tab**, and include tab
  audio if requested. Press play if needed. Stop with **Stop and analyse**.
  Check your permissions and the platform terms before capture. The receiver
  accepts only ordered, authenticated WebM chunks from this local origin.
  The tab must support Element Capture or Region Capture. Keep the player
  visible and unobstructed. Overlays, pauses and buffering can affect results.
  Times in OCR and speech evidence refer to the capture timeline. The browser
  may use its own cookies and cache. This is experimental and requires a human
  for each session. The embedded player may be unavailable.

### YouTube Shorts and watch pages in desktop Chromium

Use only content you have permission to process. Check platform terms before
sharing. For a public video, choose one of these commands.

```sh
./pirgano extract "$SHORT" --allow-browser --frames selected
./pirgano extract "$SHORT" --media-source browser --subtitles --transcribe --frames selected
./pirgano extract "$SHORT" --resolve | ./pirgano extract - --allow-browser --frames selected
```

1. On the local page, open the linked video in a separate tab and pause at
   the start. Use a dedicated tab without private information.
2. Choose that tab in the share dialog. Include tab audio for speech.
   Window and full-screen capture are rejected. Return to the local page
   and check the preview. Only **Start analysis** sends media to Pírgano.
3. Play the clip, then click **Stop and analyse** before another video starts.
   Playback is manual and runs in real time. Avoid switching content in the
   shared tab. The browser fetches playback data and may cache it.

For visual analysis the **entire selected tab** is captured, including ads,
controls, notifications and overlays. Speech-only analysis sends just tab
audio to the local receiver. Pírgano cannot verify the selected tab or
match it to the cited URL. Check `capture_verified: false` and evidence
marked `timeline: "tab_capture"`. Times follow the recording, including
pauses. The default CLI never opens the browser. The explicit browser mode
still needs readable public player metadata. Tab sharing is unsuitable for
unattended agents. No browser extension or external script is required.

Streams are transferred and decoded without writing an original video file.
Temporary PNGs and WAV audio are removed after the run. Decoding stops after
15 minutes at most. Unknown durations use up to 48 samples, close together at
first and further apart later. Pass `--duration SECONDS` (1–900) for uniform
sampling of file URLs, binary input or explicit browser capture. For TikTok
direct media the reader uses the duration supplied by the page. Inspect
`media_mode`, `branches` and `warnings` for partial results. A transcript
satisfied by captions alone skips media input entirely.

An empty binary input gives `unavailable`. If bytes arrive but the decoder
cannot read them, the affected branch reports `failed`. A decoded container
with a missing track yields `empty` for that track. Before requesting media,
Pírgano checks that the requested model files are present and nonempty. For
OCR it checks the detector and recognizer roles and sizes in the official
`Global.model_name` headers. The local worker validates the complete models
when processing an image.

## Local media

```sh
./pirgano extract --media clip.mp4 --frames selected --limit 6
./pirgano extract "$URL" --html post.html --media clip.mp4 --captions original.srt
```

Use local files you have permission to process. No license to republish is
inferred. Media is limited to 1 GiB, 15 minutes and 4K. Install a supported
FFmpeg and FFprobe separately. Inputs are restricted to single-file containers.
The decoder samples at most 48 instants. It ranks focus, exposure, temporal
coverage and perceptual diversity. With OCR enabled, a text-heavy frame gets
a lower score. This is a heuristic, not a guarantee of text-free images.
No watermark removal is performed. Only `--frames DIR` exports PNGs.

When a local request combines at least two of `--transcribe`, `--ocr` and
`--frames`, inspect `branches` and `warnings` as for streams. A missing model
leaves its branch `unavailable`. A worker or decoder error marks that branch
`failed`. For example, an unwritable PNG destination still leaves recognized
text and speech in the result. A bad input file or a failed single operation
still returns an error.

OCR intervals represent observed sample times. A single sighting has equal
start and end. Coordinates are relative to the sampled image (long edge at
most 1280 pixels). Short overlays can be missed. Supplied media and captions
are not proof that they came from the associated public URL.
Use trusted decoders and isolate untrusted media. These limits are not a sandbox.

## Local model adapters

Run `./pirgano extract --list-models` to see the choices offline. The
[model catalogue](MODELS.md) includes setup links, language groups and
local speech results. All adapters are opt-in. No weights or inference
runtimes are provisioned.

- `--ocr` uses the optional Rust `pirgano-ocr` worker with ONNX Runtime. Small is
  recommended for Japanese and Spanish. The reader identifies Tiny, Small
  or Medium from two complete, trusted local directories
  (`PIRGANO_OCR_DET`, `PIRGANO_OCR_REC`) with `inference.onnx`, `inference.yml`
  and the model's other metadata. Set `ORT_DYLIB_PATH` to the trusted native library.
  The [document extension](../documents/README.md) calls the same reader via
  `pirgano-ocr --text` on PATH. Build it separately from `extensions/ocr-rs`.
  PDF rasterization additionally uses Poppler.
- `--transcribe` uses local media or a supported stream when subtitles were not supplied
  or obtained. Use `--subtitles` with a public URL to try a published track first,
  or supply `--captions FILE`. Temporary mono 16 kHz audio and SRT output are
  deleted after processing. Model weights are never downloaded automatically.

### Local speech recognition

The standalone `tinyasr-srt` converter
is a separate GPL-3.0-or-later program. See `extensions/tinyasr-srt/README.md`
in the source checkout for its build and model layout. Place the executable
on an absolute PATH entry. Point `PIRGANO_TINYASR_DIR` at a trusted, absolute
directory of uncompressed models. The following example sets it for one call.

```sh
PIRGANO_TINYASR_DIR=/absolute/path/to/models ./pirgano extract --media clip.mp4 --transcribe
```

The default is tinyasr. If only `PIRGANO_WHISPER_MODEL` is set, the extension
uses `whisper-cli` with that absolute model path. To choose per request use
`--speech-engine tinyasr` or `--speech-engine whisper.cpp`. Pírgano never
switches engines after a missing or invalid model. Both engines
default to automatic language selection.
Use `--speech-language es` to specify a spoken language. For tinyasr, the
installed group name must include the language code, for example
`en-es-it-pt.tzf`. Pírgano checks this before opening a remote audio stream.
The separate `--language`
option only selects published subtitle tracks.

`transcript_source` records the engine and requested language. Each transcript
evidence entry includes the engine, original media source and cue times.
Treat language guesses, names and the times of speech as estimates. The OCR
adapter has been tested with stand-ins. The tinyasr path has also been tested
on local CPU with recorded speech in six languages.

## Tests

Run the [native regression suite](../../crates/pirgano-eval/README.md) from
the source checkout. The following commands include optional local data.

```sh
cargo test --locked -p pirgano-social
bash scripts/test_social_workers.sh /path/to/unpacked/pirgano
cargo build --locked -p pirgano-eval
target/debug/pirgano-eval tiktok --bin /path/to/unpacked/pirgano --corpus POSTS.json
target/debug/pirgano-eval run --bin /path/to/unpacked/pirgano --contracts --social --corpus POSTS.json --labels LABELS.json --out run.json
```

The previous readers under `tests/reference` serve as independent test
implementations. They are excluded from the package. To run those tests
or check an existing archive with the previous reader, use

```sh
python3 -B -m unittest discover -s extensions/social/tests
python3 -B extensions/social/tests/reference/bench_descriptions.py POSTS.json LABELS.json
python3 -B extensions/social/tests/reference/bench_descriptions.py POSTS.json LABELS.json --index research.sqlite3
```

The replay expects two JSON objects with a `videos` array keyed by matching
`id` fields. Posts contain TikTok item fields. Each label contains `places`
with `name` and optional `aliases`. The comparison measures normalized text
matches only. It does not identify a branch, resolve coordinates or rate a venue.

With `--index`, the evaluator reads your existing archive offline. Use a fresh
archive for each run so old records cannot conceal failed reads. It compares
descriptions, publication dates and embedded sticker text with the supplied
snapshot. A difference may reflect an edit since the snapshot. Missing posts
remain in the coverage denominator. Each labelled place counts once per post.
`preview`, `full` and `with_stickers` measure cumulative name or alias matches
in the first 160 characters, the description and the embedded text respectively.
`name_top5` counts queries where the labelled post is among the first five
passages returned for its place name. `name_or_alias_top5` also tries each
supplied alias separately. The per-post details include the matching field and
query ranks. The evaluator does not measure audiovisual accuracy or verify
claims made by the author.

The TikTok CLI check runs offline against an unpacked social bundle. It checks
alternate page layouts, identity rejection, local captions, replies, evidence
hashes, full descriptions, archive retrieval and search. Omit `--corpus` for
the synthetic smoke test. Corpus mode wraps saved fields in a reconstructed
page, so it cannot establish current network access or subtitle availability.

To check an existing archive, keep each original JSON response in a separate
`<numeric-post-id>.json` file. Use the same SQLite archive that received the
successful responses. For example, a batch of 66 attempts with one saved error
can be checked offline with

```sh
target/debug/pirgano-eval tiktok --bin /path/to/unpacked/pirgano \
  --saved /path/to/responses --archive /path/to/posts.sqlite3 \
  --expected 66 --expected-errors 1
```

`--expected` counts all response files. The error count defaults to zero.
An error file must contain only an `error` field with a nonempty string.
The check validates identity, hashes, character spans and cue times, then
reads back each successful document in full. It looks up one distinctive
passage per searchable description and per post with searchable subtitles
and checks attribution among the first 32 hits. The report contains counts
only. Retain the inputs privately. Search terms are passed to the local CLI
and may be visible to other users of the machine. This checks stored data
and retrieval. It cannot assess how faithfully subtitles reproduce speech.
