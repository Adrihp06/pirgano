# Optional social extraction (experimental)

Use `pirgano extract` for one public post or a local media file. The ordinary
`search` command still returns small snippets. This extension adds a CLI only.
It does not register MCP tools, expose local files to an HTTP server or change
the search profiles. Run without `--profile`.

## Run

In the Linux x64 bundle keep `pirgano` and `extensions/` together. From the
unpacked directory run `./pirgano extract --help`. Use Python 3.10+ and SQLite
with FTS5 for the optional archive. Only media processing needs FFmpeg and
FFprobe. The bundle contains no third-party executable, model or installer.

For development from the repository root:

```sh
cargo build --locked --release -p pirgano --features social-extract
export PIRGANO_SOCIAL_EXTENSION="$PWD/extensions/social/pirgano_social.py"
target/release/pirgano extract --help
```

The feature is off by default. Rust handles public HTTP and launches the local
Python reader in isolated mode. The override above must point to a trusted
absolute script path. You can also use `python3 -I -B extensions/social/pirgano_social.py`
directly for offline input. For live requests it looks for the feature-enabled
`pirgano` on PATH or in `PIRGANO_BIN`.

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

Live reads share the search engine's robots policy, platform lock, cooldown
and 6 MiB response limit. The extension uses no account, cookies, browser,
proxy service or third-party search API. It does not retrieve the video.
A platform can refuse the page, hide data behind JavaScript, or return an
expired subtitle link. Only one selected public track is attempted. No signed
track URLs are included in output. The status of one track says nothing about
the availability of another. `--captions FILE` accepts SRT, WebVTT, YouTube
JSON3 and timed XML. A language preference applies to track selection.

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

OCR intervals represent observed sample times. A single sighting has equal
start and end. Coordinates are relative to the sampled image (long edge at
most 1280 pixels). Short overlays can be missed. Supplied media and captions
are not proof that they came from the associated public URL.
Use trusted decoders and isolate untrusted media. These limits are not a sandbox.

## Local model adapters

Both adapters are opt-in. No weights or inference runtimes are provisioned.
The following names describe the interface for a separately managed runtime.

- `--ocr` calls the PP-OCRv6 Small detector and recognizer through PaddleOCR
  with ONNX Runtime. It expects two complete, trusted local directories
  (`PIRGANO_OCR_DET`, `PIRGANO_OCR_REC`) with `inference.onnx`, `inference.yml`
  and the model's other metadata. The reader loads once for the sampled frames.
  The [document extension](../documents/README.md) calls the same reader via
  `pirgano-ocr --text` on PATH. Keep that executable beside `local_ocr.py`.
  PDF rasterization additionally uses Poppler.
- `--transcribe` runs only when usable subtitles were not supplied or obtained.
  It decodes a temporary mono 16 kHz WAV and calls a local `whisper-cli` with
  a multilingual model file at `PIRGANO_WHISPER_MODEL`. Timings come from SRT.
  Temporary audio is deleted when processing finishes.

The prepared adapters have been tested with stand-ins. Model quality and
runtime compatibility require verification with the selected local weights.

## Tests

```sh
python3 -B -m unittest discover -s extensions/social/tests
python3 -B extensions/social/bench_descriptions.py POSTS.json LABELS.json
```

The replay expects two JSON objects with a `videos` array keyed by matching
`id` fields. Posts contain TikTok item fields. Each label contains `places`
with `name` and optional `aliases`. The comparison measures normalized text
matches only. It does not identify a branch, resolve coordinates or rate a venue.
