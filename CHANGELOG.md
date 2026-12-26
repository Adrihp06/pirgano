# Changelog

## 0.4.0

### Guided research

- Added guided research on any topic (`pirgano research` with guide options, full MCP
  `web_investigate` and HTTP `POST /v1/investigate`). It generalizes the verified-fact
  flow from the Places pilot without Travel Ruter dependencies.
- Evidence acquisition is separate from synthesis and serializable (`pirgano.evidence/v1`):
  original-language search, official-source preference, bounded parallel reads, exact
  stored source text with SHA-256, skipped-read diagnostics and reusable evidence files.
  `--acquire-only` needs no model; `--evidence FILE` skips all searches and reads; a
  repeated synthesis for the same options reuses the cached result offline.
- Fact extraction uses literal contiguous quotes verified in code against stored sources;
  figures in claims must appear in their quotes; rejected facts keep reasons. Cross-source
  contradictions are reported without choosing a winner, and reports abstain when no
  verified facts support an answer.
- Synthesis writes developed connected paragraphs in the requested language with a
  system guide for paragraph development and faithful translation; inline citations must
  refer to existing verified facts and prose figures must exist in the evidence.
- Built-in templates: `generic`, `places`, `products`, `companies`; custom JSON Schema
  validation with documented envelope, `x-official-domains` extension and example
  `examples/research/producto.json`.
- Selectable model engines: Pi models (including configured DeepSeek/Qwen entries) run
  isolated without tools, context, MCP or sessions; local OpenAI-compatible Cauce endpoints
  are supported. No secrets are stored or required for search/acquisition.
- Synthesis and schema leaves reject clear polarity inversions against the cited fact
  (`do not support` vs `support`, `unavailable` vs `available`, also from the cache),
  and boolean/text leaves need field- and value-level backing in their supporting facts
  (lexical, no extra model call).
- Hardened review findings: complete numbers with decimal/grouping variants, unit and
  context checks, date incompatibilities and multilingual negation cues; custom schemas
  expose `{data, support}` and reject untraceable/invented nested values including
  numbers and booleans (`validation.field_support`); official-domain classification
  uses exact hosts/subdomains only; output-language/template changes reuse extraction
  and contradictions; `--save-evidence` writes atomically as stages complete; shared
  process-wide run, model-call and Pi/exec process limits return saturation (HTTP 429 /
  MCP -32001), and HTTP/MCP reject client engine/model overrides with distinct
  invalid/request, saturation and internal errors.
- Search, fetch, scrape and the original passage-ranking `research` mode remain model-free
  and compatible; their MCP tool schemas and workflow digests are unchanged.

### Performance and isolation (0.4.0 tuning)

- Shared one process-wide pool of at most four HTML reader children across fetchers
  (4 GiB address-space cap for HTML plus 1 GiB for PDFs), with the 20 s exchange
  timer covering the wait for a reader slot. Eight-page extraction measured 43 %
  less peak RSS and four fewer children for about 6 % median latency in the local
  benchmark; see [docs/PERFORMANCE_0.4.0.md](docs/PERFORMANCE_0.4.0.md).
- Guided research resolves its model lazily, needs no search engine/cache/model
  for saved evidence, skips redundant contradiction calls on saved facts, and
  validates cached syntheses. Cached evidence reuse dropped from about 60 ms with
  one model call to 6.5 ms with zero requests in the local benchmark.
- Removed the extra direct `hex`/`regex` dependency edges (no new third-party
  crates), bounded Pi/Cauce outputs and isolation, deduplicated redirect/content
  reads and avoided full-page and loaded-evidence copies. The Windows-only parser
  stack thread no longer costs Unix startup latency.

### Documentation and examples

- Added [docs/RESEARCH.md](docs/RESEARCH.md), [examples/research](examples/research/README.md),
  `[research]` settings in `config.example.toml`, README guidance, agent skill guidance and
  integration table entries.
- Updated version to 0.4.0 across workspace, locks, packaging metadata and docs.

Earlier release notes are in the [GitHub Releases](https://github.com/Adrihp06/pirgano/releases)
and [docs/EVALUATION_0.2.3.md](docs/EVALUATION_0.2.3.md).
