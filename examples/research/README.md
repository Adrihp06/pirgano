# Guided research examples

These examples use the guided research pipeline: it searches in the source language,
prefers official sources, reads a bounded number of pages in parallel, extracts
facts whose quotes and figures are verified against the stored source text, reports
contradictions and synthesizes developed paragraphs in the requested language.

Search and evidence acquisition need no model or credentials. Synthesis can use Pi
models (for example the configured DeepSeek/Qwen entries) or a local
OpenAI-compatible Cauce endpoint:

```toml
[research]
engine = "cauce"                 # or "pi", or "auto"
cauce_base_url = "http://127.0.0.1:8080/v1"
cauce_model = "local-model"
# engine = "pi"
# model = "the-configured-deepseek-or-qwen-entry"
```

No API key belongs in the config. Pi uses its own external configuration; an
optional Cauce token is read only from an environment variable named by
`cauce_api_key_env`.

Generic report in Markdown (example query; use your configured engine):

```sh
pirgano research "Historia del Imperio Romano" --language es --depth thorough --format markdown
```

Product report validated against the example JSON Schema:

```sh
cd examples/research
pirgano research "Sony WH-1000XM6" --schema producto.json --format json
```

Evidence can be acquired once (no model) and reused later without new searches or
reads:

```sh
pirgano research "Sony WH-1000XM6" --acquire-only --save-evidence sony.evidence.json
pirgano research "Sony WH-1000XM6" --evidence sony.evidence.json --schema producto.json --format json --language es
```

The report envelope keeps citations, verified facts, contradictions and validation
next to `data`; a custom schema validates `data`. A copy of the product schema is
also kept at the repository root as `producto.json` so the short `--schema producto.json`
command works from the repository root.

Built-in templates: `generic` (default), `places`, `products` and `companies`.
Use `--template places|products|companies`. The full MCP server exposes the same
pipeline as `web_investigate`; `/v1/investigate` is the HTTP endpoint.
