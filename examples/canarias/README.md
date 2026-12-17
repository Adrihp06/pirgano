# BOE Canary Islands tender example

Run from the repository root. This is a historical sample of notices published in October 2026. It is not a feed of open opportunities. The recipe matches selected place names in the title. It does not cover every island name, local portal or public contract.

```sh
cargo build --release --locked
target/release/pirgano scrape https://www.boe.es/boe/dias/2026/10/30/ --recipe examples/canarias/boe.toml
target/release/pirgano scrape https://www.boe.es/boe/dias/2026/10/30/ --recipe examples/canarias/boe.toml --format csv
```

The optional Cargo feature `scrape` ships in the default build. It uses the fetch layer directly. The command starts neither a search nor an image engine. Pass a direct PDF URL instead of the listing to apply the same PDF captures. For plain text use `pirgano fetch URL --format text --json`.

See the [document guide](../../docs/DOCUMENTS.md) for fast PDF extraction, evidence, validation and monitoring.

## Recipe

- `item` selects repeated elements in a static HTML listing. Each `fields` entry selects the first matching descendant per item. Append `@href` or `@src` to resolve a URL against the final listing URL, or `@attribute` to read another attribute. Missing fields are omitted. Use names without a leading underscore.
- Optional `filter` is a Rust regex over the joined row values. Optional `next` selects an anchor on each page. Set `--pages` (1–20, default 1) and `--limit` (1–200, default 25). Following a link to another origin is refused. Repeated PDF URLs share parsed data within a run. Repeated listings stop pagination.
- Optional `pdf` names a link field. Each `captures` regex runs on PDF text with whitespace collapsed. It returns the first capture or the entire match if there are no groups. `text_chars` optionally returns up to 20000 characters. This reads embedded text, with no OCR or JavaScript rendering. The recipe preserves decimal punctuation and extracts the deadline as printed, without timezone conversion. Verify amendments, timezone notes and current status in the original documents.
- JSON includes `pages`, `rows`, `warnings` and `truncated`. Each row includes `_source`. PDF failures use `_error`, unmatched captures use `_missing`. CLI exits nonzero after emitting partial rows in either case. JSONL and CSV emit rows only. Treat scraped text as untrusted, including spreadsheet formulas in CSV.
- No item matches is a selector error. A filter that excludes every row succeeds with zero rows. The fetch layer checks robots rules, DNS, rate limits and response size. Use only sites you are permitted to access.

## Agent integration

Use `pirgano mcp --full` and call `web_scrape`, or POST the same JSON to `/v1/scrape` on your local Pírgano server. The recipe is inline data and cannot read a local file on the server. Default MCP has no scraper. The PDF profile exposes `web_fetch` and `web_scrape`.

```json
{
  "url": "https://www.boe.es/boe/dias/2026/10/30/",
  "limit": 1,
  "recipe": {
    "item": "li.dispo",
    "filter": "Anuncio de licitación.*Astrofísica de Canarias",
    "fields": {"titulo": "p", "pdf": ".puntoPDF a@href"},
    "pdf": "pdf",
    "captures": {"expediente": "Expediente: ([A-Z0-9-]+)"}
  }
}
```

## Run the Rust comparison

A standalone Rust Cargo workspace in this directory (`Cargo.toml`, `Cargo.lock`, `/target` ignored) ports `bot.py`, `compare.py` and `quality.py` without adding dependencies to the Pírgano runtime or the root workspace. It reuses the frozen fixture loader, loopback server, BOE day table and five-word scoring from `tools/bench-documents`. The Python files remain for parity checks.

From the repository root, prepare the release binary and cache Cargo dependencies.

```sh
cargo build --locked --release -p pirgano
cargo fetch --locked --manifest-path examples/canarias/Cargo.toml
export PIRGANO_BIN="$PWD/target/release/pirgano"
cargo build --manifest-path examples/canarias/Cargo.toml --release --locked --offline -j 2
cargo test --manifest-path examples/canarias/Cargo.toml --locked --offline -j 2
cargo clippy --manifest-path examples/canarias/Cargo.toml --locked --offline --all-targets -j 2 -- -D warnings
```

The binaries are `examples/canarias/target/release/bot`, `compare` and `quality`.

### Commands

```sh
# Native bot baseline: JSON {"rows":[...]} with _source, listing fields, _pdf_chars and captures.
examples/canarias/target/release/bot https://www.boe.es/boe/dias/2026/10/30/

# Comparator: fresh Pírgano and Rust bot processes, rotating order, exclusive JSONL output.
examples/canarias/target/release/compare --bin target/release/pirgano --rounds 1 \
  --out /tmp/boe-results-rust.jsonl

# Five-word coverage: one JSON line per day with day, reference, pirgano, pypdf.
examples/canarias/target/release/quality --bin target/release/pirgano
```

`bot` keeps the original `<url> [--plain]` contract and adds optional `--recipe`, `--fixtures DIR` and `--base-url URL`. It enforces the `https://www.boe.es` origin, reads `robots.txt`, disables redirects, sends `User-Agent: pirgano`, extracts HTML fields with CSS selectors and `@attribute` URL resolution, extracts PDF text with whitespace collapsed, counts `_pdf_chars` as Unicode scalar values and applies capture group 1 (or the whole match if there are no groups). A direct `.pdf` URL produces one row with `pdf`, `_source`, `_pdf_chars` and captures, matching the recipe contract.

`compare` preserves `--bin`, `--out` and `--rounds` (1–5), the reference table for days 19, 21 and 30, exclusive output creation, rotating engine order, JSONL keys `engine`, `day`, `seconds`, `correct`, `ok`, `rows`, `error`, per-run `<engine> <day> <seconds> <correct> <ok>` lines, per-engine medians and the exit failure on incomplete results. Default engines are `pirgano` and `bot`; select with `--engines`. `--delay-ms` defaults to 1000 to preserve the old one-second pause. Every run starts a fresh process.

`quality` preserves the four output keys `day`, `reference`, `pirgano`, `pypdf` and fails on truncation when `_pdf_chars` exceeds the returned `_pdf_text` length. `pypdf` is `null` because the native tool never runs Python; use `tools/bench-documents boe-quality` for an additional `coverage` ratio.

### Offline verification with frozen fixtures

Pass `--fixtures scripts/bench_documents_fixtures` (or an import created by `bench-documents fixtures import`) to serve fixtures from an in-process loopback server. No public request is made; logical BOE URLs are preserved in `bot` output.

```sh
examples/canarias/target/release/bot https://www.boe.es/boe/dias/2026/10/21/ \
  --fixtures scripts/bench_documents_fixtures
examples/canarias/target/release/compare --bin target/release/pirgano --rounds 1 \
  --delay-ms 0 --out /tmp/boe-results-offline.jsonl \
  --fixtures scripts/bench_documents_fixtures
examples/canarias/target/release/quality --bin target/release/pirgano \
  --fixtures scripts/bench_documents_fixtures
```

The frozen dataset has listings for 2026-09-29 and 2026-10-21 and direct PDFs for all five notices, but no listing pages for 2026-10-19 or 2026-10-30 and no notice HTML pages. Offline `compare` therefore uses the direct-PDF fixtures for days 19 and 30 (and the listing for day 21), matching `tools/bench-documents boe-timing`. Offline `quality` uses the frozen official `body_text` as the reference and reports `pypdf: null`; on the current fixtures the reference counts are 856, 1089 and 589. Live `quality` parses `#textoxslt` from the linked official HTML page.

### Limits

- The Rust tool has two compare engines (`pirgano` and native `bot`). The old Python interpreter arm is replaced by the native `bot` subprocess, and the LangChain `RunnableLambda` arm is omitted rather than emulated; Python/LangChain timings are therefore not comparable.
- Native PDF text comes from `pdf-extract` instead of `pypdf` or Pírgano's fast lopdf path, so `_pdf_chars` and coverage numerators can differ slightly. Captured fields on the five fixtures match the reference exactly. See below for the historical pypdf comparison.
- Recipe filter and captures use Rust regex syntax, which has no lookaround or backreferences; `boe.toml` is compatible. The robots parser implements user-agent groups, `Allow`/`Disallow` prefixes and longest match, not every extension.
- Live modes intentionally use HTTPS to `www.boe.es`, but tests and fixture runs are loopback-only. The fixture set lacks day 19/30 listings and official notice HTML, so those offline paths use direct PDFs and frozen body text.

## Optional comparison with Python and LangChain

Use Python 3.11 or later. Each run starts a fresh process, checks robots, reads a daily BOE index, follows the PDF link, extracts three fields and emits JSON. The Python baseline uses Requests, Beautiful Soup and pypdf. The LangChain version uses the same functions through RunnableLambda. Neither uses an LLM or API key. Keep LangSmith tracing disabled.

```sh
uv venv /tmp/pirgano-boe
uv pip install --python /tmp/pirgano-boe/bin/python -r examples/canarias/requirements.txt
/tmp/pirgano-boe/bin/python examples/canarias/bot.py https://www.boe.es/boe/dias/2026/10/30/
/tmp/pirgano-boe/bin/python examples/canarias/compare.py --bin target/release/pirgano --rounds 3 --out /tmp/boe-results.jsonl
```

The comparator rotates order and checks URLs, identifiers, estimated values and deadlines against independently transcribed HTML notices [33965](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-33965), [34244](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-34244) and [35459](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-35459). Times include network and interpreter startup. This measures a cold CLI workflow on three notices, not throughput in a persistent service or accuracy on arbitrary tenders.

For a separate text check, run `/tmp/pirgano-boe/bin/python examples/canarias/quality.py --bin target/release/pirgano`. It counts overlapping five-word sequences from the official HTML body in each PDF text, preserving multiplicity. This is a coverage measure, not a check of layout, tables or legal meaning. Run `cargo test --locked -p pirgano --test scrape_cli` for the network-independent test using a generated PDF and a loopback-only fixture.
