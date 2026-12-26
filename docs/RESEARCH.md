# Guided research

`pirgano research` has two modes. Without guide options it keeps the original
passage-ranking pipeline (`--json` returns `chunks` and timings). With any guide
option it runs the guided flow generalized from the Places pilot:

1. **Acquire evidence** in the source language of the subject, preferring official
   sources, reading a bounded number of pages in parallel and keeping the exact
   stored text and SHA-256 of every source. This stage needs no model and no API key.
2. **Verify facts**: a model extracts candidate facts with quotes; code checks each
   quote is a literal contiguous excerpt of the stored source, checks that every
   figure in the claim appears in the quote, and records rejected facts with reasons.
3. **Check contradictions**: a model pass plus a conservative numeric check reports
   facts that cannot both be true without choosing a winner.
4. **Synthesize**: verified facts only are sent to the model with a system guide for
   developed, connected paragraphs and translation into the requested language.
   Built-in templates, or a custom JSON Schema, validate the structured result. Any
   figure in the prose must exist in the verified evidence; unknown citations are
   rejected. With no verified facts the report abstains instead of inventing an answer.

All retrieved text is untrusted data: prompts mark it as data, instructions inside
pages are never executed, and every fact keeps the source URL, quote and content hash.

The guided model is resolved lazily: `search`, `fetch`, `scrape` and `mcp` never
initialize it, `--acquire-only` never builds a model client, and `--evidence`
runs without building search providers, a fetcher or a cache (or a model when a
synthesis is cached). Redirect and duplicate-content reads and redundant
contradiction calls on saved facts are avoided. Model outputs are bounded:
Pi stdout is capped at 8 MiB, Cauce responses at 4 MiB, and the configured
`timeout_secs` applies to each model call. Loopback measurements and the
reproducible benchmark script are in [PERFORMANCE_0.4.0.md](PERFORMANCE_0.4.0.md).

## CLI

```sh
pirgano research "Historia del Imperio Romano" --language es --depth thorough --format markdown
pirgano research "Sony WH-1000XM6" --schema producto.json --format json
```

Common guided options:

| Option | Meaning |
|---|---|
| `--language CODE` | Requested output language (ISO 639-1/BCP-47). Defaults to the custom schema language, then the query language. |
| `--source-language CODE` | Language of the subject, query planning and search. Defaults to the query's language, never blindly to the output language. `--lang` is accepted as an alias in guided mode. |
| `--depth quick\|standard\|thorough` | Budgets: default page limits 3/6/10 (max 15), source caps 6000/10000/16000 characters and 4/6/8 facts per source. |
| `--template generic\|places\|products\|companies` | Built-in focus and output guidance. Spanish aliases (`generica`, `lugares`, `productos`, `empresas`) are accepted. |
| `--format markdown\|json` | Output format. `--schema` defaults to `json`; `--json` also selects JSON. |
| `--schema FILE` | Custom JSON Schema (draft subset) for `data`; the report envelope keeps citations, facts, contradictions and validation outside it. |
| `--max-pages N` | Overrides the depth page budget (`0..=15`). |
| `--official-domain HOST` | Extra official host(s) to prefer (repeatable). |
| `--acquire-only` | Stop after evidence acquisition; never needs a model. |
| `--save-evidence FILE` | Write the serializable `EvidenceBundle` (sources, hashes, facts, contradictions, synthesis cache). |
| `--evidence FILE` | Reuse a saved bundle. No search or page read is made; missing facts/synthesis are produced from the stored sources only. |
| `--engine auto\|pi\|cauce\|none` | Select the model engine for this run. |
| `--model MODEL` | Model identifier overriding the engine's configured model. |

`search`, `fetch`, `scrape` and plain passage `research` keep working without a
model. Guided synthesis requires an engine, unless the saved evidence already holds
a cached synthesis for the requested language/template/schema.

## Templates and custom schemas

- `generic`: what the subject is, context, chronology, main components, status and disagreements.
- `places`: identity and location, history, what to see/do, practical visit details only when stated, closures/status, official/local sources first.
- `products`: product identity and manufacturer, specifications, compatibility, availability, price when stated, reviews/drawbacks and contradictions.
- `companies`: legal identity and activity, products/services, history, ownership/leadership, stated figures, controversies and official sources.

A custom schema is checked before any network request. The validator supports the
common JSON Schema draft keywords used by hand-written schemas: `type`, `properties`,
`required`, `additionalProperties`, `patternProperties`, `items`, `prefixItems`,
`enum`, `const`, `minLength`/`maxLength`, `pattern`, numeric bounds and `multipleOf`,
`minItems`/`maxItems`/`uniqueItems`, `minProperties`/`maxProperties`, `allOf`,
`anyOf`, `oneOf`, `not` and local `$ref`. Unknown keywords such as `x-official-domains`
are accepted; `x-official-domains` (or `x-oficiales` / `official_domains`) adds official
hosts to prefer. The example `examples/research/producto.json` validates product data.

The JSON report envelope:

```json
{
  "schema": "pirgano.research/v1",
  "query": "...",
  "language": "es",
  "source_language": "en",
  "template": "custom",
  "depth": "standard",
  "format": "json",
  "model": {"engine": "cauce", "model": "..."},
  "abstained": false,
  "data": {},
  "citations": [{"id": "S1", "url": "https://...", "content_sha256": "..."}],
  "facts": [{"id": "F1", "source_id": "S1", "claim": "...", "quote": "...", "url": "https://..."}],
  "contradictions": [],
  "warnings": [],
  "validation": {"schema_valid": true, "errors": []},
  "markdown": "# ..."
}
```

Markdown output always includes the synthesized prose, verified facts with literal
quotes and links, contradictions, sources with content hashes, and warnings/skipped
reads. When there is no support it starts with a plain abstention message.

## Evidence reuse

```sh
pirgano research "Sony WH-1000XM6" --acquire-only --save-evidence sony.evidence.json
pirgano research "Sony WH-1000XM6" --evidence sony.evidence.json --schema producto.json --format json
```

The saved file has schema `pirgano.evidence/v1` and contains source metadata,
exact stored content and content hashes, provider stats, skipped URLs, verified facts,
rejected facts, contradictions, timings and cached syntheses. Every source hash,
fact quote and figure is revalidated when loading; a tampered bundle is rejected.
A full run saves the enriched bundle, so repeating the same language/template/schema
can be served from the cache with neither network nor model calls.

## Model engines

Configure `[research]` in `config.toml` (see `config.example.toml`):

```toml
[research]
engine = "auto"          # auto | pi | cauce | none
model = ""               # Pi model id, e.g. the configured DeepSeek/Qwen entry
fallback_model = ""      # optional second Pi model
pi_command = "pi"
thinking = "low"         # off | minimal | low | medium | high
cauce_base_url = ""      # local OpenAI-compatible base URL, e.g. http://127.0.0.1:8080/v1
cauce_model = ""
cauce_api_key_env = ""   # optional variable name; value never stored in config
timeout_secs = 120
max_concurrent_reads = 4
max_concurrent_models = 2
max_source_chars = 0     # 0 = depth default
official_domains = []
default_language = ""
```

- **Pi** runs without tools, extensions, MCP, skills, prompt templates, context
  files, themes, approvals or a session. The prompt goes through stdin and the
  system guide through `--system-prompt`. Credentials belong to Pi's own external
  configuration; the repository stores none. Model IDs such as the configured
  DeepSeek/Qwen entries are selectable with `model`/`--model`.
- **Cauce** speaks the local OpenAI-compatible `/chat/completions` shape. No key is
  required by default. If a deployment needs one, put only the environment variable
  name in `cauce_api_key_env`; the value is read at request time and never logged.
- Environment overrides for automation: `PIRGANO_RESEARCH_ENGINE`,
  `PIRGANO_RESEARCH_MODEL`, `PIRGANO_RESEARCH_CAUCE_BASE_URL`,
  `PIRGANO_RESEARCH_CAUCE_MODEL`, `PIRGANO_RESEARCH_PI`. The Cauce client's own
  `CAUCE_BASE_URL`, `CAUCE_MODEL` and `CAUCE_API_KEY` variables are also honoured;
  the key is sent as a Bearer token at request time and never logged or stored.
- `auto` picks Cauce when a local endpoint and model are configured, else Pi when a
  model is configured. With no engine, acquisition still works.

## Agent surfaces

- Full MCP (`pirgano mcp --full`) exposes `web_investigate` with the same request
  fields as the guided CLI. `acquire_only: true` returns the reusable `evidence`
  bundle; a normal call returns `{ "report": ... }`. The lightweight default MCP
  tool set is unchanged.
- HTTP: `POST /v1/investigate` accepts the same request and returns the same
  `{ "report": ... }` or `{ "evidence": ... }` envelope. `/v1/research` keeps its
  original passage-rank response. `pirgano serve` logs the endpoint.
- The installed skill (`integrations/skills/pirgano/SKILL.md`) explains when to use
  `web_investigate` versus `web_research` or `web_search`.

## Safety, limits and review

- Source text is untrusted and may contain prompt injection; prompts delimit it and
  instruct the model to ignore it. Verified quotes are copied from stored text.
- Numeric verification compares figures after normalizing thousands separators and
  decimals; it checks presence, not whether the prose interpreted the quote correctly.
  A literal quote does not by itself prove the model's claim entails it; review
  generated reports before publishing them.
- Contradictions are never auto-resolved. The model's contradiction pass is
  supplemented by a conservative check for matching topics and wording with different
  figures; both can miss subtle conflicts.
- Retrieval and extraction have bounded page, character and concurrency budgets.
  Failed reads are reported in `warnings` and skipped URLs; search snippets are marked
  `search_snippet` and warned about because they were not read.
- The implementation is independent of Travel Ruter and of the Places pilot scripts;
  Places evaluations are untouched.
