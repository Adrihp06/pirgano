# tinyasr-srt

Standalone Rust converter for local WAV files. It writes UTF-8 SubRip captions
to standard output. It does not need Pírgano, Python, an account or a network
connection at runtime. It is an independent Cargo workspace licensed under
[GPL-3.0-or-later](LICENSE).

## Build from this directory

Use a recent stable Rust compiler, Bash and Git with partial clone support.
The preparation step fetches pinned source files into the ignored `vendor/`
directory. The build downloads Hound via Cargo. Neither step installs models.

```sh
./prepare.sh
cargo test --locked
cargo build --locked --release
```

## Model directory

Use trusted, local, **decompressed** files. Keep the upstream filenames after
removing the final `.gz`. Use the language groups you need. The converter reads
the following files directly from one directory.

| File | Role |
|---|---|
| [tinylid.bin](https://github.com/dkaraush/tinylid/tree/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f) | Spoken language identification in automatic mode |
| [silero_vad.onnx](https://github.com/dkaraush/tinyasr/tree/169abbc3984a909935e89b4b538fa70844863233/models) | Voice activity and pause detection |
| `en-es-it-pt.tzf` | English, Spanish, Italian and Portuguese |
| `fr-de.tzf` | French and German |
| `ja.tzf` | Japanese |

The VAD and recognition files are in the same [upstream directory](https://github.com/dkaraush/tinyasr/tree/169abbc3984a909935e89b4b538fa70844863233/models).
The language detector comes from the separate tinylid revision above.
[SHA256SUMS](SHA256SUMS) lists the compressed files tested on Linux x86-64.
With the five archives in the current directory, verify them with
`sha256sum --check /path/to/tinyasr-srt/SHA256SUMS` before decompressing.

## Run

```sh
./target/release/tinyasr-srt /absolute/models speech.wav > speech.srt
./target/release/tinyasr-srt /absolute/models speech.wav es > spanish.srt
```

Supply mono PCM16 at 16 kHz, maximum 15 minutes. A successful silent recording
produces empty output. A missing group fails the conversion. The optional
language code bypasses tinylid. The default is `auto`. Group lookup matches
language codes in the hyphen-separated filename and checks the model's language
list. In case of overlapping groups, the first filename in sorted order wins.
Only the groups in the table were tested, with six languages excluding Italian.

In automatic mode the detector works on speech regions separated by about
1.5 seconds of inactivity. Very short sounds can be grouped with adjacent
speech. Long continuous regions are split near quiet points at 24–30 seconds.
An uncertain prediction immediately after such a cut may use the previous
language. Rapid language changes and background music can still cause errors.
Only one recognition group is loaded at a time. The 250 MiB goal is a measured
target on the tested files, not a hard memory cap.

## Optional use with Pírgano

From the repository root with a social-enabled binary and a local model directory:

```sh
PATH="$PWD/extensions/tinyasr-srt/target/release:$PATH" \
PIRGANO_TINYASR_DIR=/absolute/models \
./target/release/pirgano extract --media clip.mp4 --transcribe
```

This example sets the environment for one invocation. The parent program
supplies a temporary WAV and reads the SRT output.

## Distribution

The converter links [tinyasr](https://github.com/dkaraush/tinyasr) and
[tinylid](https://github.com/dkaraush/tinylid) by dkaraush (GPL-3.0-or-later)
and [Hound](https://github.com/ruuda/hound) (Apache-2.0). It is built separately
from the MIT Pírgano workspace. No converter, weights or upstream library source
is included in the Pírgano binary packages.

If distributing this executable, preserve license and copyright notices,
include the GPL and provide the complete corresponding source under its terms,
including dependency sources and build scripts. Keep the upstream notices.
The tinyasr author expressly includes recognition weights under the GPL.
Review the terms for any separately distributed models, including
[Silero VAD](https://github.com/snakers4/silero-vad), before bundling them.
