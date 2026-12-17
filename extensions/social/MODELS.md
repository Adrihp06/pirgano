# Choosing local speech and OCR models

Run `./pirgano extract --list-models` in the optional bundle for the offline JSON
catalogue. It lists compatible files and source links, regardless of what is
installed. The user chooses and installs the runtime and weights separately.
Use absolute paths. The examples below set variables for a single command.

## Speech

Start with **tinyasr** for the six languages tested. Add only the recognition
groups you need. If only Whisper is configured, Pírgano uses Whisper. If both
are configured, `--speech-engine whisper.cpp` overrides tinyasr. The choice
only applies to `--transcribe` when usable subtitles are absent. A failed
recognizer never triggers a second engine.

### tinyasr

1. Build the converter from the Pírgano source checkout following
   `extensions/tinyasr-srt/README.md`. Put `tinyasr-srt` on an absolute PATH
   entry. This GPL-3.0-or-later program is separate from the MIT binary.
2. In [tinyasr models](https://github.com/dkaraush/tinyasr/tree/169abbc3984a909935e89b4b538fa70844863233/models)
   choose `silero_vad.onnx.gz` and one or more recognition groups.
   The tested groups are `en-es-it-pt.tzf.gz`, `fr-de.tzf.gz` and `ja.tzf.gz`.
   Italian and the other groups were not evaluated.
3. For automatic detection also get [tinylid.bin.gz](https://github.com/dkaraush/tinylid/blob/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz).
   Check the five reference archives against the converter's SHA256SUMS in
   the source checkout. Decompress your selection into one directory and keep
   each filename without the final `.gz`. For languages outside the detector's
   coverage, specify the language explicitly.

For Spanish alone, `en-es-it-pt.tzf` and `silero_vad.onnx` suffice with a language hint.

```sh
PIRGANO_TINYASR_DIR=/models/tinyasr ./pirgano extract --media clip.mp4 --transcribe --speech-language es
```

### Whisper

Install [whisper-cli](https://github.com/ggml-org/whisper.cpp) on an absolute
PATH entry and select one [multilingual GGML file](https://huggingface.co/ggerganov/whisper.cpp/tree/main).
For example, use Base for broader language coverage on a small memory budget.

```sh
PIRGANO_WHISPER_MODEL=/models/ggml-base-q5_1.bin ./pirgano extract --media clip.mp4 --transcribe --speech-engine whisper.cpp
```

### What the speech tests measured

Local CPU run on Linux x86-64, Intel Core i5-13600KF. We used the first 10
distinct test sentences in each of six languages from [Google FLEURS](https://huggingface.co/datasets/google/fleurs)
(CC BY 4.0), with automatic language selection. The table shows the initial
standalone recognizer tests with mono 16 kHz audio, including model loading.
Peak RSS covers one recognizer process, excluding Pírgano and media decoding.

| Tested selection | Peak RSS (MiB) | Word error, ES/EN/PT/DE/FR | Character error, JA |
|---|---:|---:|---:|
| tinyasr + tinylid | 103.2 | 6.6% | 9.0% |
| ggml-tiny-q5_1.bin | 159.5 | 26.5% | 41.3% |
| ggml-base-q5_1.bin | 227.5 | 16.3% | 24.2% |
| ggml-small-q5_1.bin | 488.9 | 8.8% | 15.6% |

Lower error is better. Each rate uses total edit distance divided by total
reference units after Unicode NFKC, case and punctuation normalization.
A second set of 60 clips with tinyasr reached 116.9 MiB, 8.1% word error and
4.5% Japanese character error. Read speech is a limited proxy for social video.
Long audio and other language groups may exceed these measurements. The 250 MiB
target is not enforced.

We also evaluated [Moonshine Tiny Streaming](https://github.com/moonshine-ai/moonshine/blob/main/docs/models/available-models.md)
(Spanish and Japanese with language supplied), [TranscribePsy2 Q4](https://huggingface.co/qvac/TranscribePsy2-250M-EU-sub-ggufs)
(five European languages, 388 MiB peak) and [OmniASR Q4_K](https://huggingface.co/cstr/omniASR-CTC-300M-v2-GGUF)
(543.2 MiB peak). These have no built-in runner. To use their output, export
timed captions externally and pass `--captions FILE.srt` or `--captions FILE.vtt`.

## OCR for frames, images and scanned PDFs

Start with **PP-OCRv6 Small** for Spanish and Japanese. Build the standalone
Rust worker in `extensions/ocr-rs` and put it on an absolute PATH entry.
Set `ORT_DYLIB_PATH` to the absolute path of a trusted ONNX Runtime CPU
library supporting API 20. The worker is experimental. It groups connected
text regions into horizontal boxes, so its crops can differ from PaddleOCR.

```sh
cargo build --locked --manifest-path extensions/ocr-rs/Cargo.toml --release
export PATH="$PWD/extensions/ocr-rs/target/release:$PATH"
```

Select one row and save each complete official model directory separately, including
`inference.onnx`, `inference.yml` and the accompanying metadata. Keep filenames
unchanged. The reader detects the variant from both YAML headers. Both directories
are required for offline use. The links pin Apache-2.0 snapshots. Compare
`sha256sum` for each ONNX file with `ocr.variants.<size>.onnx_sha256` in
`./pirgano extract --list-models` before using it.

| Variant | Detector | Recognizer | Combined ONNX files | Japanese |
|---|---|---|---:|---|
| Tiny | [det](https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_det_onnx/tree/2ba1506c0380b8f0b03dd142459aac66d4421f6c) | [rec](https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_rec_onnx/tree/2612ab37152ae0a677521bae4e1e3d4fb4cf7c30) | 6.0 MiB | No |
| Small | [det](https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/tree/28fe5895c24fd108c19eb3e8479f4ab385fbfc62) | [rec](https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/tree/b8f84f0b80c529de40b4fbb3544b84fa7233a513) | 29.6 MiB | Yes |
| Medium | [det](https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/tree/61323801669c338b7891481ec7bac61ce31b576a) | [rec](https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/tree/50c7eacafc52fa7bcf4194e8cd08e46f8558504b) | 132.2 MiB | Yes |

Language coverage comes from [PaddleOCR](https://www.paddleocr.ai/latest/en/version3.x/algorithm/PP-OCRv6/PP-OCRv6.html).
File sizes exclude metadata and runtime memory. The Rust worker reuses the
recognizer for both quarter-turns of tall line crops. This needs no extra
weights. The optional [real OCR tests](../ocr-rs/README.md) check a Japanese
sign with Small at 0°, 90° and 270°. Document unwarping, upside-down pages
and traditional vertical writing remain outside that test.

```sh
PIRGANO_OCR_DET=/models/small_det PIRGANO_OCR_REC=/models/small_rec \
  ./pirgano extract --media clip.mp4 --ocr
PIRGANO_OCR_DET=/models/small_det PIRGANO_OCR_REC=/models/small_rec \
  pirgano-documents ocr scan.pdf
```

Scanned PDFs also require Poppler. The [document reader](../documents/README.md)
limits virtual address space to 1024 MiB by default. Keep the default unless
the worker reports allocation errors. For trusted inputs on hosts with enough
memory, retry with `--max-memory-mib 2048`. This is a configurable ceiling,
not a measured requirement or a guarantee of success.

Run `pirgano-ocr image.png` to inspect JSON text, scores and boxes.
The OCR worker and voice engines have separate builds. Neither is included
in the social bundle.
