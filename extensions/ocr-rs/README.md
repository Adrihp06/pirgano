# pirgano-ocr

Experimental standalone Rust worker for local PP-OCRv6 ONNX exports. It uses
a caller-provided CPU ONNX Runtime library. It has no model or runtime downloader.
The main Pírgano build and the social bundle omit this worker.

Build from the repository root with

```sh
cargo build --manifest-path extensions/ocr-rs/Cargo.toml --release --locked
export PATH="$PWD/extensions/ocr-rs/target/release:$PATH"
```

Set `ORT_DYLIB_PATH` to an absolute path to a trusted ONNX Runtime shared
library supporting API 20. Point `PIRGANO_OCR_DET` and `PIRGANO_OCR_REC`
at the complete directories of the same [model variant](../social/MODELS.md).
Run `pirgano-ocr image.png` for JSON or `pirgano-ocr --text image.png`
for plain text. All three inputs are local. Only use trusted models.

The worker expects a DB probability map and a CTC recognizer with a character
dictionary. It uses axis-aligned connected components and line crops. Boxes
and reading order can differ from PaddleOCR. When a detected
region is at least 1.5 times as high as it is wide, the worker tries both
quarter-turns with the same recognizer. It also checks the upright crop
when neither direction scores well. Boxes remain in the original coordinates.
This heuristic handles sideways lines. It can miss upside-down scans, vertical
writing, skewed text and regions the detector never found.

For an isolated character the worker looks for a stroke in both axes within
the padded crop. An interior pixel must differ from the range of its two
endpoints by at least eight levels in at least one colour channel on a row
and on a column. This suppresses readings from flat tiles and straight
colour boundaries. Tightly clipped or very faint characters can be lost.
Shapes such as rings can still be read as letters. Confidence is the mean
CTC probability at emitted tokens and does not establish that text is present.

To exercise real weights locally, configure the three paths above and set
`PIRGANO_TEST_JA_FONT` to a Japanese font. The suite includes an empty image
and colour bars without labels. Use Small and FFmpeg with drawtext for the
complete suite. It also checks the same Japanese text at 0°, 90° and 270°
and verifies that boxes stay inside the original image.

```sh
cargo test --release --locked --manifest-path extensions/ocr-rs/Cargo.toml --test real_ocr -- --ignored --nocapture
```
