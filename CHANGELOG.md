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
- Search, fetch, scrape and the original passage-ranking `research` mode remain model-free
  and compatible; their MCP tool schemas and workflow digests are unchanged.

### Documentation and examples

- Added [docs/RESEARCH.md](docs/RESEARCH.md), [examples/research](examples/research/README.md),
  `[research]` settings in `config.example.toml`, README guidance, agent skill guidance and
  integration table entries.
- Updated version to 0.4.0 across workspace, locks, packaging metadata and docs.

Earlier release notes are in the [GitHub Releases](https://github.com/Adrihp06/pirgano/releases)
and [docs/EVALUATION_0.2.3.md](docs/EVALUATION_0.2.3.md).
