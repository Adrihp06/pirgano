# bench-documents

Offline, native Rust replacement for the Pírgano arm of `scripts/bench_documents*.py`,
the frozen BOE fixtures loader, and the Pírgano side of `examples/canarias`
(the historical `quality.py`, `compare.py` and `test_boe.py` checks).

It is a standalone Cargo workspace (`Cargo.lock` included, `target/` ignored). It uses no
Python runtime, starts no public network requests, and serves the frozen BOE artifacts
from an in-process loopback HTTP server bound to `127.0.0.1:0`. The frozen dataset in
`scripts/bench_documents_fixtures/` and `examples/canarias/boe.toml` is read and verified,
never modified.

## Build and test

Run from this directory:

```sh
cargo build --release --locked --offline -j 1
cargo test --locked --offline -j 1
```

`cargo` must already be available; `--offline` uses the local crate cache. The binary is
`tools/bench-documents/target/release/bench-documents`.

Tests cover fixture hash/schema verification, native fixture import into a temporary
directory, the loopback server, five-word coverage, exact scoring, process sampling,
timeouts, MCP content parsing, and an optional end-to-end test of all seven scenarios
against the existing `target/release/pirgano` (or `PIRGANO_BIN`). No test invokes Python.

## Commands

All commands accept `--project-root DIR` globally; defaults are resolved from this
repository checkout (`examples/canarias/boe.toml` and `scripts/bench_documents_fixtures`).
Every command accepts `--bin PATH` where it runs Pírgano; the default is
`target/release/pirgano`.

### Fixtures

```sh
bench-documents fixtures check
bench-documents fixtures import --report /path/to/boe-report --fixtures /tmp/fixtures
```

`fixtures check` checks every manifest byte count and SHA-256, the recipe SHA-256,
reference schema/fields, recipe captures against reference title/body text, and listing
titles against notice titles. It prints the seven scenario names.

`fixtures import` implements the BOE report importer natively, refuses to write inside the
report directory, and verifies listing/notice title agreement and recipe captures.

### Pírgano benchmark

```sh
tools/bench-documents/target/release/bench-documents run \
  --bin target/release/pirgano \
  --out /tmp/bench-documents-run
```

Options mirror the Pírgano arm of `scripts/bench_documents.py`:

| Option | Meaning |
|---|---|
| `--bin PATH` | existing Pírgano binary |
| `--fixtures DIR` | alternate fixture directory |
| `--recipe PATH` | alternate recipe (default `examples/canarias/boe.toml`) |
| `--out DIR` | output directory; default a fresh temp directory |
| `--force` | allow a non-empty output directory |
| `--engines pirgano[,other]` | accept `pirgano`; other engine names are warned and skipped |
| `--cold-rounds N` | fresh-process runs per scenario (default 3) |
| `--warm-rounds N` | measured persistent MCP calls per scenario (default 5) |
| `--warmup N` | discarded warm calls (default 1) |
| `--seed N` | deterministic native rotation seed |
| `--timeout S` | warm call timeout (default 60) |
| `--cold-timeout S` | fresh-process timeout (default 120) |
| `--skip-cold` | skip fresh processes |
| `--skip-warm` | skip persistent engine; quality is skipped too |
| `--skip-quality` | skip the `_pdf_text` coverage pass |
| `--no-results` | omit full result payloads from `rows.jsonl` |

The run writes `meta.json`, `rows.jsonl`, `quality.jsonl`, `summary.json` and
`summary.md`. Cold runs call `pirgano -c CONFIG scrape URL --recipe RECIPE` in a fresh
process. Warm runs spawn `pirgano -c CONFIG mcp --full` once, initialize MCP, measure
startup/context, and call `web_scrape` over stdio. The quality pass uses the recipe with
`text_chars = 20000` and computes the same lexical five-word overlap against the frozen
reference body. CPU, PSS (`smaps_rollup`, falling back to `VmRSS`), process-tree sampling
and allocated binary blocks are measured natively from `/proc` and `stat`.

### Verify all seven scenarios

```sh
tools/bench-documents/target/release/bench-documents verify \
  --bin target/release/pirgano
```

This runs all seven scenarios cold through `scrape` and warm through MCP `web_scrape` with
`_pdf_text` quality coverage. It exits nonzero unless every scenario returns the exact
expected rows, field values, listing titles and non-empty coverage.

### BOE quality and timing (`examples/canarias`)

```sh
tools/bench-documents/target/release/bench-documents boe-quality --bin target/release/pirgano
tools/bench-documents/target/release/bench-documents boe-timing \
  --bin target/release/pirgano --rounds 1 --out /tmp/boe-timing.jsonl
```

`boe-quality` emits one JSON object per day (`19`, `21`, `30`) with `day`, `reference`,
`pirgano`, `pypdf` (always `null`), and `coverage`. It checks `_pdf_chars` against the
20,000-character text and compares against the frozen reference body instead of fetching
official HTML, so no public request or pypdf runtime is needed.

`boe-timing` reproduces the Pírgano arm of `examples/canarias/compare.py`: fresh CLI runs
in rotating day order, exact URL/field checks against the independently transcribed
reference table, per-run JSONL when `--out` is given, per-run `pirgano DAY SECONDS CORRECT
OK` lines, and the median. `--delay-ms` inserts a pause (default 0; old code slept one
second); `--out` is optional and creates exclusively.

```sh
tools/bench-documents/target/release/bench-documents boe-check --bin target/release/pirgano
```

`boe-check` is the native replacement for the BOE regression check: it runs all seven
scenarios with `fast_pdf = true` and `fast_pdf = false`, adds `provenance = true` to a
temporary recipe copy, and checks row counts, exact fields, PDF URLs, provenance URLs and
(where fast) provenance pages. It does not modify the frozen recipe.

## Verification performed (2026-12-16, Linux x86_64)

Both binaries were verified independently over loopback only, with no public requests:

| Binary | `verify` (7 scenarios cold + warm quality) | `boe-check` (both readers, 7 scenarios) |
|---|---|---|
| `target/migration/baseline/core` | 7/7 ok; all fields and titles exact; coverage non-empty | 14/14 ok |
| `target/release/pirgano` | 7/7 ok; all fields and titles exact; coverage non-empty | 14/14 ok |

A full 3-cold / 5-warm / 7-quality run of each binary produced 56 timed rows and 7 quality
rows with 0 failures; quality aggregated to 7/7 complete scenarios, 8/8 rows, 24/24 fields,
3/3 titles and 99.16% five-word coverage. `boe-quality` on `target/release/pirgano`
reported 848/856 (99.07%) for day 19, 1081/1089 (99.27%) for day 21 and 585/589 (99.32%)
for day 30; `pypdf` is `null` because this tool never runs Python. `boe-timing` with one
round reported all three days correct and ok (about 19 ms, 50 ms and 29 ms on that run;
timings are machine-specific).

These are verification snapshots, not stable performance claims; rerun the commands and
record the machine, binary hash, fixture hashes and recipe hash from `meta.json`.

## Frozen fixtures and files

The tool defaults to the existing frozen dataset:

- `scripts/bench_documents_fixtures/` (`manifest.json`, `reference.json`, two listing
  HTML files, five notice PDFs) — verified on every run; never rewritten unless
  `fixtures import` is deliberately pointed at a new directory.
- `examples/canarias/boe.toml` — recipe path and SHA-256 are checked against
  `reference.json`.

Expected scenario set (7): two listing scenarios (`list-2026-09-29`,
`list-2026-10-21`) and five direct-PDF scenarios (`pdf-31534`, `pdf-31537`, `pdf-33965`,
`pdf-34244`, `pdf-35459`).

## Limitations versus the old commands

- **Pírgano arm only.** The Python, LangChain and Playwright benchmark engines,
  `bench_documents_worker.py`, their `--python`/`--langchain`/`--playwright`/`--chrome`
  options and their worker envelopes are not implemented. `--engines pirgano` works;
  other names produce a warning and are skipped. Selecting only unavailable engines exits
  with `no engines available`.
- **No Python runtime at all.** `examples/canarias/compare.py` and `quality.py` are only
  partially replaced: the Pírgano measurements and quality counts are native, while
  `pypdf`/Python/LangChain comparison arms are absent (`pypdf: null`). The old Python
  interpreter startup/import timing and Python package footprint have no equivalent.
- **BOE day 19 and 30 listings are not in the frozen dataset.** `boe-quality` and
  `boe-timing` therefore run the direct-PDF scenarios for days 19 (`33965`) and 30
  (`35459`), and the frozen listing scenario for day 21 (`34244`). The old scripts
  fetched live daily listing pages for all three days; that listing work is absent for
  days 19 and 30, and no live HTML notice pages are fetched. Quality uses the frozen
  official `body_text` from `reference.json` as the reference instead of parsing a live
  HTML page.
- **No public network.** Old `examples/canarias/bot.py`, `compare.py` and `quality.py`
  targeted `https://www.boe.es`; this tool is loopback-only, clears proxy variables and
  uses temporary `HOME`/cache directories. Real network latency, TLS, robots variation
  and CDN behavior are intentionally out of scope.
- **Timing differences.** `boe-timing` has no cross-engine rotation (only Pírgano runs),
  defaults to no 1-second sleep, makes `--out` optional, and uses native JSON output.
  `bench_documents.py`'s seeded shuffle uses Python's `random.Random`; this native tool
  uses a deterministic PRNG, so scenario order for a given seed can differ (all scenarios
  are still run each round).
- **Quality equivalence.** Coverage matches the old NFKC + casefold + `\w+` five-word
  multiset overlap on this Spanish fixture text. The casefold helper covers the special
  mappings relevant here; exotic Unicode casefold cases beyond the fixture alphabet are
  not guaranteed identical to Python's full Unicode table.
- **Metadata differences.** `meta.json` keeps the old schema/keys for the Pírgano arm but
  reports `machine.runtime = "native-rust"` and `machine.python = null`;
  `hashes.scripts` hashes the native executable as `harness` and sets `worker` and
  `fixtures` to `null` (there are no Python script files to hash). `limits` records the
  native-only scope.
- **Import parity.** The native fixture importer reproduces the report layout and is
  tested on a synthetic report; the original source report directory is not present in
  this repository, so byte-for-byte import of the historical report was not rerun. The
  checked-in frozen dataset remains untouched.
- **Not covered.** the separate `cargo test -p pirgano --test scrape_cli` target, browser/Playwright baselines, OCR, live
  Pírgano service endpoints, and arbitrary document layouts/encrypted or scanned PDFs are
  outside this replacement's scope, matching the narrow historical BOE workload.
