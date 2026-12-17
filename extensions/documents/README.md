# pirgano-documents

An optional, standalone extension that turns local files into JSON for an agent:
Office documents, ZIP archives, RSS/Atom feeds, sitemaps and OCR of PDFs and images.
The Pírgano binary neither depends on it nor calls it. It never opens a network connection.

## Install

Build the standalone Rust reader on Linux. Run these commands from the repository root.

```bash
cargo build --locked --release --manifest-path extensions/documents/rust/Cargo.toml
install -Dm755 extensions/documents/rust/target/release/pirgano-documents ~/.local/bin/pirgano-documents
~/.local/bin/pirgano-documents doctor
```

OCR is optional. It uses the [local image reader](../social/README.md#local-model-adapters)
shared with the media extension. Its `pirgano-ocr --text IMAGE` interface accepts
a local image and writes UTF-8 text. PDF input additionally needs Poppler
(`pdfinfo` and `pdftoppm`). A normal PDF with embedded text needs neither.

`pirgano-documents doctor` checks tool paths and local model directory metadata
without loading a model. Only absolute directories on `PATH` are searched.
The [native worker](../ocr-rs/README.md) receives `ORT_DYLIB_PATH`, `PIRGANO_OCR_DET` and `PIRGANO_OCR_REC`. Choose a matching
[PP-OCRv6 pair](../social/MODELS.md#ocr-for-frames-images-and-scanned-pdfs)
for both paths. Small is recommended for Spanish and Japanese. The command does
not install runtimes, fetch weights or fall back to a hosted service.
The default 1 GiB address-space cap may need adjustment for native ML runtimes.
On Linux the reader and each worker enforce `RLIMIT_AS`, preserving stricter
inherited limits. This bounds virtual address space per process. Memory-mapped
files and reserved address ranges count toward the cap. A rejected allocation
in the reader returns `limit_exceeded` and exit code 4.

## Interface

```text
pirgano-documents office FILE [--max-cells N]          docx, xlsx or pptx
pirgano-documents zip list FILE
pirgano-documents zip read FILE MEMBER                 exact member name
pirgano-documents feed FILE [--max-items N]            RSS 1.0/2.0, Atom, sitemap, index; .gz too
pirgano-documents ocr FILE [--lang auto] [--first-page N] [--max-pages N] [--dpi N]
pirgano-documents doctor
```

The format is detected from the content, not the file extension. Put `--` before a file name
that starts with `-`. To fetch a remote feed or document, download it first with a tool you trust.

Stdout is always exactly one JSON object (except `--help`):

```json
{"ok":true,"schema":1,"command":"feed","format":"rss","truncated":false,"warnings":[],"data":{}}
{"ok":false,"schema":1,"error":{"code":"limit_exceeded","message":"..."}}
```

| Exit | Error codes |
|---|---|
| 0 | success; check `truncated` and `warnings` |
| 1 | `path_denied`, `not_found`, `unsupported_format`, `invalid_archive`, `invalid_document`, `invalid_xml`, `unsafe_xml`, `invalid_input`, `interrupted` |
| 2 | `usage` |
| 3 | `missing_tool` |
| 4 | `limit_exceeded` |
| 5 | `tool_failed`, `internal_error` |

### `data` by command

- **docx**: `properties`, `blocks`, `headers`, `footers`, `footnotes`, `endnotes`, `comments`.
  A block is `{"type":"paragraph","text"}` or `{"type":"table","rows":[[cell, ...]]}`.
- **xlsx**: `properties`, `sheets[] = {name, state, cells[]}`. A cell is
  `{ref, type, value, formula?}`; `type` is `string`, `number`, `boolean`, `date`, `error` or
  `empty` (a formula with no saved result). Numbers are **strings**, so no digit is lost.
- **pptx**: `properties`, `slides[] = {number, hidden, blocks, notes}` in presentation order.
- **zip list**: `entries[] = {name, size, compressed_size, directory, flags}` with flags
  `unsafe_path`, `duplicate`, `symlink`, `encrypted`.
- **zip read**: `{name, size, encoding, content}`; `encoding` is `utf-8` or `base64`.
- **feed**: `{title, link, total_items, items[]}`. Items have any of `title`, `link`, `id`,
  `published`, `updated`, `author`, `summary`; sitemap items `loc`, `lastmod`, `changefreq`,
  `priority`. Missing values are omitted.
- **ocr**: `{language, pages[] = {page, text}}`.

## Limits

Every command accepts these options.

| Option | Default | Bounds |
|---|---|---|
| `--max-input-bytes` | 50 MiB | the file on disk |
| `--max-member-bytes` | 32 MiB | one decompressed ZIP member or gzip feed |
| `--max-total-bytes` | 128 MiB | all decompression in one run |
| `--max-entries` | 10000 | ZIP entries (the central directory is also capped at 8 MiB) |
| `--max-ratio` | 200 | compression ratio of members over 1 MiB |
| `--max-elements` | 1000000 | XML elements in one run; nesting is fixed at 200 |
| `--max-chars` | 200000 | extracted text; JSON punctuation and keys are extra |
| `--max-memory-mib` | 1024 | address space of the process and of each OCR tool |
| `--timeout` | 60 s | wall time of the whole run, including all OCR pages |
| `--root DIR` | off | only read files beneath `DIR` |

`office` also has `--max-cells` (50000), `feed` has `--max-items` (500) and `ocr` has
`--max-pages` (10) and `--dpi` (200).

Past `--max-chars`, `--max-cells`, `--max-items` or `--max-pages` the output is cut and
`truncated` is `true`. The other limits fail the run with no partial result. A workbook of
roughly 200,000 two-cell rows already passes one million XML elements: raise `--max-elements`
(and perhaps memory) to read a larger one, even if you only want its first cells. JSON overhead
matters too: `--max-chars 200000` on a numeric sheet printed about 600 KB.

## Security

- **Extracted content is untrusted data.** It can contain instructions aimed at an agent, HTML
  and `javascript:` links. Nothing here sanitises or follows it.
- **Paths.** Only regular files; URLs, devices, FIFOs and directories are refused. Without
  `--root`, any file the user can read is accepted and symlinks are followed. **Set `--root`
  when an agent or other untrusted party chooses the path**: it refuses `..`, paths outside and
  every symlink below the root. It does not stop hard links that already exist inside it.
- **ZIP.** Nothing is written to disk, so a hostile member name cannot escape; `zip list` flags
  the names another extractor should reject. Only stored and deflate members are read.
  Duplicate names are refused because different readers pick different copies.
- **XML.** Any DOCTYPE or entity declaration is rejected, so there is no entity expansion or
  external entity. External Office relationships are ignored.
- **OCR.** The input is copied to a private temporary directory, checked against image and PDF
  signatures, and rendered with fixed arguments without a shell.
- **Not a sandbox.** The OCR worker and Poppler parse hostile data in native code.
  Resource limits contain runaway use, not a memory-safety bug. For hostile files, run the
  command in a container or with `bwrap`, with no network, and keep these packages patched.
  If the process is killed with SIGKILL, a running OCR tool survives until its CPU limit and
  the temporary copy stays behind. An emergency exit on allocation failure can also
  leave a private temporary directory behind.

## Assumptions and gaps

- Office output is text and structure for reading, not a faithful rendering. Styles, list
  numbering, images, charts, SmartArt, tracked-change metadata and macros are not extracted.
  Deleted tracked text is left out; inserted text is included.
- xlsx formulas are not evaluated: values are the ones the writing program saved. Only the first
  cell of a shared formula shows it. Common date formats become ISO dates; locale-specific
  built-in formats, currencies and percentages stay as raw numbers. `_xHHHH_` escapes are not
  decoded and merged ranges are not reported.
- Legacy `.doc`, `.xls`, `.ppt`, encrypted Office files, `.xlsb` and OpenDocument are not
  supported.
- Feed dates are passed through as written. Relative links and `xml:base` are not resolved, and
  an HTML page is not a feed even if it links to one.
- OCR rasterises every PDF page, even one with a text layer, so it can introduce errors that
  plain text extraction would not. Pírgano's own page reader is the better choice for web PDFs.
  Accuracy depends on scan quality. The multilingual adapter uses `--lang` as a metadata
  hint only. The document output contains plain text per page. Image formats depend on
  the worker. Multi-frame images are not processed as video. Password-protected PDFs fail.
- The standalone Rust reader targets Linux. Other systems have not been validated.

## Tests

```bash
cargo test --locked --manifest-path extensions/documents/rust/Cargo.toml
cargo build --locked --manifest-path extensions/documents/rust/Cargo.toml
PIRGANO_DOCUMENTS_BIN="$PWD/extensions/documents/rust/target/debug/pirgano-documents" python3 -B -m unittest discover -s extensions/documents/tests -v
```

Fixtures are generated by the tests, including an image-only PDF, and nothing is downloaded.
Real OCR tests require a local reader, both model directories and Poppler.
The default suite checks the process boundary with a stand-in executable.

With [the Rust OCR worker](../ocr-rs/README.md) on PATH and its local models
configured, run all five optional document checks with Poppler installed.

```sh
cargo test --release --locked --manifest-path extensions/documents/rust/Cargo.toml --test real_ocr -- --ignored --test-threads=1
```
