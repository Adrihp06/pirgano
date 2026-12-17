# Document benchmark

## Repeat the offline checks in Rust

The [native document benchmark](../tools/bench-documents/README.md) tests
both BOE readers against frozen listings and PDFs on a local HTTP server.
Run these commands from the repository root.

```sh
cargo build --release --locked -p pirgano
cargo build --release --locked --manifest-path tools/bench-documents/Cargo.toml
export PIRGANO_BIN="$PWD/target/release/pirgano"
bench=tools/bench-documents/target/release/bench-documents
"$bench" verify --bin "$PIRGANO_BIN"
"$bench" boe-check --bin "$PIRGANO_BIN"
```

`verify` checks the dataset, captured values, cold CLI calls, warm MCP calls
and text coverage. `boe-check` runs each of seven scenarios with both PDF
readers and checks field provenance. These scenarios reuse five PDFs.
Five-word coverage measures overlap with official body text. It cannot
establish layout, OCR quality or the meaning of the documents.

## Optional comparison with other stacks

The historical `scripts/bench_documents.py` benchmark runs the Python,
LangChain and Playwright implementations on the same fixtures. Use it for
those comparisons only. The native checker and the default CI path require
none of those packages.

## Local baseline for 0.1.0

A Linux x86-64 run on an Intel Core i5-13600KF at commit `cfae7fa` used the default
26.2 MiB release binary and frozen fixtures served over loopback. All 56 timed
requests succeeded. In a separate quality pass all 7 scenarios matched, including
8 expected rows, 24 field values and 3 listing titles. Those rows include repeated
notices across scenarios.

Across the seven scenarios, median latency was 17 ms for 21 fresh CLI calls and
7 ms for 35 calls to a persistent MCP process. For the September listing with
two linked PDFs, the medians were 23 ms and 14 ms respectively. The small sample
excludes public internet latency, browser rendering and OCR. It does not predict
response times from the live BOE site.

```sh
cargo build --release --locked -p pirgano
python3 scripts/bench_documents.py --bin target/release/pirgano --engines pirgano --cold-rounds 3 --warm-rounds 5
```

## Workload

The sample is the historical Canary Islands BOE tender example in
`examples/canarias/`. One request reads a daily BOE listing, filters notices by title,
follows the linked PDF and extracts three fields:

- `expediente`
- `valor_estimado_eur`
- `plazo`

The recipe is `examples/canarias/boe.toml`. The same recipe is passed to every engine.
Direct-PDF requests apply the same `captures` without a listing.

| Scenario | Kind | Documents |
|---|---|---|
| `list-2026-09-29` | complete daily listing | 31534, 31537 |
| `list-2026-10-21` | complete daily listing | 34244 |
| `pdf-31534` | direct PDF | 31534 |
| `pdf-31537` | direct PDF | 31537 |
| `pdf-33965` | direct PDF | 33965 |
| `pdf-34244` | direct PDF | 34244 |
| `pdf-35459` | direct PDF | 35459 |

The two listing pages contain hundreds of unrelated rows; only the notices above match
the recipe filter. The direct PDFs separate PDF parsing and field extraction from listing
parsing. All five notices are text PDFs. There is no OCR fixture.

## Engines

| Name | Cold path | Warm path |
|---|---|---|
| `pirgano` | `pirgano scrape` in a fresh process | `pirgano mcp --full`, `web_scrape` |
| `python` | `bot.py` functions in a fresh interpreter | persistent `bot.py` worker |
| `langchain` | `RunnableLambda` chain in a fresh interpreter | persistent chain worker |
| `playwright` | headless Chromium in a fresh interpreter | persistent browser worker |

- **Python** calls `bot.listing` and `bot.documents` from
  `examples/canarias/bot.py` through a local `bot.get` override. It uses Requests,
  Beautiful Soup and pypdf.
- **LangChain** composes the same two functions with `RunnableLambda`. It uses no LLM,
  prompt, retriever or agent and no API key. It measures orchestration overhead only.
- **Playwright** fetches bytes with `APIRequestContext`, loads listing HTML with
  `page.set_content`, disables JavaScript and aborts page subresources. PDF extraction
  is pypdf. This is an HTML DOM plus browser-process baseline, not a rendered-page
  benchmark. Direct-PDF requests do not use the page at all.
- **Pírgano warm** needs `mcp --full`: the light MCP surface does not expose
  `web_scrape`, and a named `scrape` or `pdf` profile hard-sets
  `fetch.allow_private_ips=false`, so it cannot reach the loopback fixture. `--full`
  exposes every tool and its schema. That context cost is measured separately; see
  [Assumptions and limits](#assumptions-and-limits).

The cold and warm paths are different interfaces. Compare Pírgano cold with Python cold,
and Pírgano warm with Python warm. Do not compare a cold CLI process with a warm worker.

## Run it

No Cargo build is required. Pass an existing binary.

```sh
python3 -B scripts/bench_documents_test.py
python3 -B scripts/bench_documents.py --bin target/release/pirgano --out "$HOME/.cache/pirgano-results/run1"
```

The default run uses 3 cold rounds, 5 warm rounds and 1 discarded warmup per warm engine.
A full run with all four engines takes roughly one to two minutes on a current laptop.

| Option | Meaning |
|---|---|
| `--bin PATH` | existing Pírgano binary (default `target/release/pirgano`) |
| `--out DIR` | output directory; default a fresh directory under the system temp dir |
| `--force` | allow a non-empty output directory |
| `--engines pirgano,python,langchain,playwright` | run a subset; unavailable names produce a warning |
| `--python PATH` | interpreter with Requests, Beautiful Soup and pypdf |
| `--langchain PATH` | interpreter with `langchain-core` and the same Python packages |
| `--playwright PATH` | interpreter with Playwright and pypdf |
| `--chrome PATH` | Chromium or headless-shell executable |
| `--cold-rounds N` | fresh-process executions per scenario; `0` disables cold |
| `--warm-rounds N` | measured persistent calls per scenario; `0` disables timed warm calls |
| `--warmup N` | discarded warm calls per engine before measuring |
| `--seed N` | deterministic rotation of scenarios and engines |
| `--timeout S` | warm call timeout |
| `--cold-timeout S` | fresh-process timeout |
| `--skip-cold` | skip the fresh-process phase |
| `--skip-warm` | skip persistent engines; quality is skipped too |
| `--skip-quality` | skip the `_pdf_text` coverage pass |
| `--no-results` | omit full result payloads from `rows.jsonl` |
| `--fixtures DIR` | alternate fixture directory |

Scenario and engine order rotate each round, so a slow first request or a warm page cache
does not always hit the same side. The random seed is recorded in `meta.json`.

Missing optional engines are skipped with a warning; Pírgano never depends on them. The
harness clears `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` is set for loopback,
and Pírgano runs with `PIRGANO_KEYLESS=1` and a temporary `HOME`.

## One-time environments

Use Python 3.11 or later. Each optional baseline needs a local interpreter with its dependencies.
Use separate virtual environments for comparable incremental disk sizes. A shared interpreter
has no isolated environment size. When no interpreter is specified, the current one is tried.

A minimal setup with `uv`:

```sh
uv venv "$HOME/.cache/pirgano-bench"/plain
uv pip install --python "$HOME/.cache/pirgano-bench"/plain/bin/python requests beautifulsoup4 pypdf

uv venv "$HOME/.cache/pirgano-bench"/chain
uv pip install --python "$HOME/.cache/pirgano-bench"/chain/bin/python \
  -r examples/canarias/requirements.txt

uv venv "$HOME/.cache/pirgano-bench"/browser
uv pip install --python "$HOME/.cache/pirgano-bench"/browser/bin/python playwright pypdf
"$HOME/.cache/pirgano-bench"/browser/bin/python -m playwright install chromium
```

Then pass the paths explicitly, or set `BENCH_DOCUMENTS_PYTHON`,
`BENCH_DOCUMENTS_LANGCHAIN`, `BENCH_DOCUMENTS_PLAYWRIGHT` and
`BENCH_DOCUMENTS_CHROME`. When `--chrome` is omitted, the harness looks for a headless
shell or Chromium under `~/.cache/ms-playwright`. Version numbers are read from each
interpreter and recorded in `meta.json`; pin them in CI or when comparing runs.

## Fixtures

`scripts/bench_documents_fixtures/` holds verbatim public BOE artifacts:

- `boe29.html` and `boe21.html`: complete daily listings for 29 September and 21 October
  2026;
- five `BOE-B-2026-*.pdf` notice files;
- `reference.json`: expected title, three captured fields and the official notice body
  text used for coverage;
- `manifest.json`: byte counts and SHA-256 hashes.

The PDFs and listings are served from an in-process loopback HTTP server. The server also
serves `robots.txt` and returns 404 for every other path. No external host is contacted.
The expected fields and titles were transcribed from the official notice HTML pages, not
from either PDF parser.

The fixture set can be rebuilt without modifying the source report directory:

```sh
python3 -B scripts/bench_documents_fixtures.py \
  --import-report /path/to/boe-report
python3 -B scripts/bench_documents_fixtures.py --check
```

The importer reads `boe21`, `boe29`, `{id}.pdf` and `{id}.html` from the report directory,
writes only the fixture directory, and refuses to write inside the report directory. It
fails if a listing title differs from the notice title or if a recipe capture no longer
matches the official text.

The harness verifies every fixture hash on each run. If `examples/canarias/boe.toml`
changes, the reference recipe hash no longer matches and the test suite fails until the
fixtures are regenerated or the expected values are updated deliberately.

## What is measured

### Latency and CPU

| Metric | Definition |
|---|---|
| startup | spawn to ready. Pírgano: MCP `initialize` plus `tools/list`. Workers: ready line after imports and, for Playwright, browser launch. |
| cold | fresh process: spawn, imports, browser launch when applicable, robots, listing and PDF. Wall clock to process exit. |
| warm | persistent process: request written to completion of the response. Startup and discarded warmup are excluded. |
| CPU | user plus system CPU seconds, not a percentage. Cold uses a `RUSAGE_CHILDREN` delta around one process. Warm reads `/proc/<pid>/stat` for the process tree (`utime + stime + cutime + cstime`). |

CPU includes parsing, serialization and browser work, including idle browser processes
during the call window. It does not include wall-clock waiting for I/O.

### Memory and footprint

- **PSS** is read from `/proc/<pid>/smaps_rollup` and summed over the process tree.
  Falling back to `VmRSS` is supported when `smaps_rollup` is unavailable.
- Cold peak PSS is sampled every 5 ms. Warm working PSS is sampled every 50 ms; the
  median and peak of the working phase are reported. The startup peak is reported apart.
- **Footprint** is allocated disk blocks (`st_blocks * 512`) of the Pírgano binary, a Python
  virtual environment, or a virtual environment plus the selected Chromium directory.
  It excludes the operating-system Python and shared libraries and does not follow
  symlinks.

PSS sampling can miss a very short cold peak. Chromium shared pages make the browser
number approximate; summing PSS over a process tree is not an exact unique-memory count.

### Payload and tokens

Every result is parsed and re-serialized as compact canonical JSON. `payload_chars` is
the character count, `payload_bytes` the UTF-8 byte count, and `tokens_est` is
`payload_chars // 4`. The estimate is crude, especially for Spanish and JSON punctuation,
and is not a tokenizer count.

The payload is the engine's actual response, including provenance and envelope fields.
Pírgano adds `pages`, `warnings` and `truncated`; Python adds the PDF URL on direct-PDF
requests. Read quality and payload size together.

For Pírgano MCP only, `context_chars` and `context_tokens_est` cover initialization
instructions plus the tool list. The workers have no MCP schema, so the value is `n/a`.
The `--full` tool set makes this cost large; it is reported because a real agent pays it.

### Quality

Each scored result is checked against the reference for its scenario:

- expected rows are found by PDF file name; unknown rows are counted;
- all three captured fields must match exactly;
- for listing scenarios, the title must match exactly; direct PDFs have no title
  expectation;
- `complete` requires the exact expected row set, no unknown rows, every field and every
  expected title.

The separate quality pass requests `_pdf_text` (20,000 character limit). Pírgano uses
`text_chars = 20000` in the recipe; the workers extract PDF text with pypdf. **Coverage**
is the multiset overlap of five-word sequences between that text and the official notice
body, preserving multiplicity, divided by the reference total. It is lexical, not
semantic.

The quality pass is not used for timing. The timed rows carry their own field/title
scores, so a fast but wrong run is visible even with `--skip-quality`.

## Output

A run directory contains:

| File | Contents |
|---|---|
| `meta.json` | versions, machine, settings, hashes, fixture list, server request counts and warnings |
| `rows.jsonl` | one timed cold or warm row: latency, CPU, memory, payload, quality and optionally the full result |
| `quality.jsonl` | one coverage row per engine and scenario; full payloads are omitted |
| `summary.json` | aggregated cold/warm/quality statistics, per scenario and per engine |
| `summary.md` | compact tables for reading |

`meta.json` deliberately omits absolute home paths, host names and credentials. The
fixtures and recipe hashes identify the sample. The machine block gives OS, kernel, CPU
count and Python version.

## Reading a run

1. Check `warnings`, `errors` and `ok_rate`. A rate-limited or crashed engine is not a
   slow engine.
2. Compare cold with cold and warm with warm. Startup is not part of warm latency.
3. Read median and p90 together. The sample is small; a single outlier is not a result.
4. Check `quality.complete_scenarios` and the field counts before comparing speed.
5. Treat payload and context tokens as estimates and read the raw shape difference.
6. Read a few results in `rows.jsonl` to see whether the same facts were extracted.
7. Record the date, machine, versions and fixture hashes with any quoted number.
8. Run more rounds and, where possible, another machine before generalizing.

## Assumptions and limits

- **One workflow.** Five notices and two listings are not a document-extraction benchmark
  for arbitrary HTML, PDFs, languages or layouts. The filters, captures and expected
  values are specific to this historical sample.
- **Exact-string rubric.** A different but legally equivalent number, date wording or
  whitespace fails. Read raw rows before treating one field mismatch as an engine error.
- **Text PDFs only.** No OCR, encryption, signatures, scanned pages, forms or tables.
- **No network variation.** Loopback has no DNS, TLS, remote rate limiting, robots
  changes or CDN behavior. Real-world latency and failure rates can differ.
- **Playwright is not rendering.** JavaScript is disabled and subresources are aborted.
  The benchmark measures browser startup and DOM parsing, not a full page render. PDFs
  use pypdf, the same parser as the Python baseline, so PDF quality differences are not a
  browser effect.
- **LangChain is not an agent.** `RunnableLambda` composition measures framework
  overhead only. It says nothing about LangChain with an LLM, tools, memory or retries.
- **Pírgano MCP uses `--full`.** The light surface has no `web_scrape`; named profiles force
  private-IP blocking, so they cannot reach the loopback fixture. This inflates Pírgano's
  warm startup, RAM and context tokens relative to a scrape-only service. The REST
  `/v1/scrape` endpoint is not measured. That endpoint would avoid the tool-schema cost.
- **Different interfaces.** Cold CLI, MCP and custom workers are not interchangeable.
  Their payload shapes and error conventions also differ.
- **Small samples.** The default round counts are a development budget, not a statistical
  significance test. Bootstrap intervals are not computed.
- **Sampling.** PSS is sampled; short cold processes can be undercounted. CPU reads can
  miss a process that exits between samples. Browser shared memory is approximate.
- **Footprint is not runtime weight.** Virtual environments and browser files include
  caches and symlinks, and exclude the system interpreter. Allocated blocks depend on the
  file system.
- **Token estimates are rough.** Characters divided by four is not a tokenizer. Spanish,
  JSON and URLs tokenize differently. Context bytes and output bytes are not additive.
- **Coverage is lexical.** Five-word overlap does not prove layout, tables, legal meaning
  or that the PDF body matches the HTML body. Official HTML can contain navigation text
  or differ from the signed PDF.
- **Fixtures age.** They are public notices from September and October 2026. A recipe
  change, a new parser or a new fixture set can move every number. The hashes make the
  change visible.
- **Machine-specific.** CPU count, kernel, Python build, Chromium build, page cache,
  thermal state and other processes all matter. Compare runs on the same machine.
- **Author bias.** The workload, harness and rubric live in the Pírgano repository, written
  by its side of the comparison. Treat that as a possible bias and inspect the fixtures.

## Privacy and safety

Only public BOE documents are stored. The run needs no provider keys, search engine,
cookies or external network. Each engine gets a temporary `HOME`; proxy variables are
cleared; Pírgano runs keyless. Use a separate output directory. Review local paths and captured errors before sharing a report.

## Files

- `scripts/bench_documents.py`: harness, fixture server, process metrics, scoring and
  summaries.
- `scripts/bench_documents_worker.py`: one-shot or persistent Python, LangChain and
  Playwright worker.
- `scripts/bench_documents_fixtures.py`: fixture loader, verifier and importer.
- `scripts/bench_documents_test.py`: offline unit tests and an optional Pírgano binary
  integration test.
- `scripts/bench_documents_fixtures/`: frozen public fixtures, reference and manifest.
