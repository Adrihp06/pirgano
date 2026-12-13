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

## Reproduce the comparison

Use Python 3.11 or later. Each run starts a fresh process, checks robots, reads a daily BOE index, follows the PDF link, extracts three fields and emits JSON. The Python baseline uses Requests, Beautiful Soup and pypdf. The LangChain version uses the same functions through RunnableLambda. Neither uses an LLM or API key. Keep LangSmith tracing disabled.

```sh
uv venv /tmp/pirgano-boe
uv pip install --python /tmp/pirgano-boe/bin/python -r examples/canarias/requirements.txt
/tmp/pirgano-boe/bin/python examples/canarias/bot.py https://www.boe.es/boe/dias/2026/10/30/
/tmp/pirgano-boe/bin/python examples/canarias/compare.py --bin target/release/pirgano --rounds 3 --out /tmp/boe-results.jsonl
```

The comparator rotates order and checks URLs, identifiers, estimated values and deadlines against independently transcribed HTML notices [33965](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-33965), [34244](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-34244) and [35459](https://www.boe.es/diario_boe/txt.php?id=BOE-B-2026-35459). Times include network and interpreter startup. This measures a cold CLI workflow on three notices, not throughput in a persistent service or accuracy on arbitrary tenders.

For a separate text check, run `/tmp/pirgano-boe/bin/python examples/canarias/quality.py --bin target/release/pirgano`. It counts overlapping five-word sequences from the official HTML body in each PDF text, preserving multiplicity. This is a coverage measure, not a check of layout, tables or legal meaning. Run `python3 scripts/test_scrape_cli.py` for the network-independent test using a generated PDF and a loopback-only fixture.
