# Guided research

`pirgano research` has two modes. Without guide options it keeps the original
passage-ranking pipeline (`--json` returns `chunks` and timings). With any guide
option it runs the guided flow generalized from the Places pilot:

1. **Acquire evidence** in the source language of the subject, preferring official
   sources, reading a bounded number of pages in parallel and keeping the exact
   stored text and SHA-256 of every source. This stage needs no model and no API key.
2. **Verify facts**: a model extracts candidate facts with quotes; code checks each
   quote is a literal contiguous excerpt of the stored source, checks complete numeric
   values (grouping and decimal variants), units and nearby context, incompatible
   dates and negation cues across several languages, and records rejected facts with
   reasons. These are conservative structural checks, not a semantic-entailment proof.
3. **Check contradictions**: a model pass plus a conservative numeric check reports
   facts that cannot both be true without choosing a winner.
4. **Synthesize**: verified facts only are sent to the model with a system guide for
   developed, connected paragraphs and translation into the requested language.
   Built-in templates, or a custom JSON Schema, validate the structured result. Any
   figure in the prose must exist in the verified evidence; unknown citations are
   rejected, and custom-schema leaves must carry field-level support (see below). With
   no verified facts the report abstains instead of inventing an answer. Passing
   structural checks does not guarantee semantic fidelity: review generated prose.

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
| `--save-evidence FILE` | Atomically write the serializable `EvidenceBundle` as soon as evidence is acquired and after analysis, so synthesis/provider failures preserve acquired evidence; early failures never truncate an existing file. |
| `--evidence FILE` | Reuse a saved bundle. No search or page read is made; missing facts/synthesis are produced from the stored sources only. Output language or compatible template changes reuse stored facts and contradictions rather than re-extracting them; identical options with a cached synthesis make zero model calls. |
| `--engine auto\|pi\|cauce\|none` | Select the model engine for this local CLI run. HTTP/MCP reject request-level engine/model overrides and use server configuration. |
| `--model MODEL` | Model identifier overriding the engine's configured model for this local CLI run. Rejected on HTTP/MCP surfaces. |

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

For custom schemas the model returns a wrapper rather than raw data:

```json
{
  "data": {"precio": 449, "disponible": true, "especificaciones": {"peso": 254}},
  "support": {
    "/precio": ["F1"],
    "/disponible": ["F3"],
    "/especificaciones/peso": ["F2"]
  }
}
```

`data` is validated against the schema (including `additionalProperties: false`) and
stored as the report's `data`. `support` maps every non-null leaf JSON Pointer
(including nested objects, arrays, numbers and booleans) to existing verified fact IDs;
the field paths are recorded back in `validation.field_support`. Numbers must occur in
the supporting facts (so invented values such as a price of `42` or weight `9.9` are
rejected even when structurally valid), and strings with inline `[F#]` markers still
work for compatibility. Positive direct documents can also be accepted when each leaf
is inferable from a fact (literal text or number) or carries inline citations; null
leaves need no support. Identical options can reuse a cached synthesis; old cached
entries without `field_support` remain readable.

Boolean and text leaves are checked for real backing, not just for an existing fact ID,
and the same checks apply to explicit `support`, inline `[F#]` citations and inferred
support (including cached syntheses, which are revalidated on every reuse):

- A boolean needs a supporting fact that mentions the field name (words from the last
  pointer segment, in the facts' language or the quote's) with the same polarity: `true`
  needs an affirmative statement and no negated one, `false` a negated statement and
  no affirmative one. Name the field after the fact's wording (`carga_inalambrica`,
  `wireless_charging`); a field that cannot be matched, or a fact about something else,
  is rejected, so the model should use `null` or omit it, or the run abstains.
- A text value must find its words in its supporting facts (one to four words: all of
  them; longer text: most of them), and must not invert their polarity.
- In prose, a sentence cannot affirm what the fact it cites negates, or negate what it
  affirms (`do not support` / `no admiten` / `unavailable` / `no disponible` against
  their positive forms), unless another cited fact states the same polarity.

These are lexical, clause-level checks with no extra model call and negligible cost.
They do not understand synonyms or paraphrases that share no words with the fact, nor
negation scope in long or ambiguous sentences. They reduce, not remove, the need to
review generated reports.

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
rejected facts, contradictions, timings, per-field support and cached syntheses.
Every source hash, fact quote, figure and claim-support check is revalidated when
loading; a tampered bundle is rejected. A full run saves the enriched bundle
atomically after acquisition, extraction, contradiction analysis and synthesis.
`--save-evidence` therefore survives a subsequent synthesis or provider failure, and a
failure before new evidence exists leaves an existing valid file untouched. Writing
goes through a temporary file in the destination directory and an atomic rename.

Repeating the same language/template/schema/facts can be served from the cache with
neither network nor model calls. Reusing saved evidence with a different output
language or compatible template keeps the stored sources, facts and contradictions;
only the requested synthesis is generated, with no extraction or contradiction model
calls.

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
max_concurrent_models = 2   # extraction workers and process-wide model-call cap
max_concurrent_runs = 2     # process-wide guided research runs (HTTP/MCP/CLI share)
max_concurrent_processes = 2 # process-wide Pi/exec child processes
max_source_chars = 0     # 0 = depth default
official_domains = []
default_language = ""
```

Limits are process-wide across every `web_investigate` / `/v1/investigate` caller and
CLI run: run admission rejects excess with saturation, concurrent model calls share one
process semaphore, and Pi/fallback child processes share another (bundled HTML/PDF
reader children keep their separate global pools and address-space caps). Values are
clamped to safe bounds on startup; configure them on the server, never per request.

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

- Full MCP (`pirgano mcp --full`) exposes `web_investigate` with the guided request
  fields. `acquire_only: true` returns the reusable `evidence` bundle; a normal call
  returns `{ "report": ... }`. The lightweight default MCP tool set is unchanged.
- HTTP: `POST /v1/investigate` accepts the guided request and returns the same
  `{ "report": ... }` or `{ "evidence": ... }` envelope. `/v1/research` keeps its
  original passage-rank response. `pirgano serve` logs the endpoint.
- HTTP/MCP clients cannot select `engine` or `model` per request (those overrides are
  CLI-only): they must use the server's approved `[research]` configuration/environment
  and cannot point the server at another model endpoint or run Pi outside it. Invalid
  requests return HTTP 400 (`kind: invalid_request`) or MCP `invalid_params` (-32602),
  global saturation returns HTTP 429 (`kind: saturated`) or MCP error code -32001
  (`kind: saturated`), and internal/provider failures return HTTP 500 (`kind: internal`)
  or MCP internal error (-32603).
- The installed skill (`integrations/skills/pirgano/SKILL.md`) explains when to use
  `web_investigate` versus `web_research` or `web_search`.

## Safety, limits and review

- Source text is untrusted and may contain prompt injection; prompts delimit it and
  instruct the model to ignore it. Verified quotes are copied from stored text.
- Numeric verification compares complete numeric tokens after normalizing thousands
  separators and decimal variants; unit/context, date and negation checks are
  conservative structural checks across languages. They check presence and gross
  incompatibility, not whether the prose interpreted the quote correctly. A literal
  quote or passing field-support check does not prove the model's claim semantically
  entails it; review generated reports before publishing them.
- Contradictions are never auto-resolved. The model's contradiction pass is
  supplemented by a conservative check for matching topics and wording with different
  figures; both can miss subtle conflicts.
- Retrieval and extraction have bounded page, character and concurrency budgets.
  Research runs, model calls and Pi/exec child processes have shared process-wide
  limits. Failed reads are reported in `warnings` and skipped URLs; search snippets are
  marked `search_snippet` and warned about because they were not read.
- Official-source classification only accepts configured hosts, real subdomains of
  official brand/institutional suffixes (`.gov`, `.gob`, `.gouv`, `.edu`, `.ac`,
  country variants) or exact trusted reference suffixes; prefix/partial tricks such as
  `sony.evil.test`, `a.gov.evil.com` or `notwikipedia.org` are not treated as official.
  Tourism/municipality keywords at most adjust ranking, never official status.
- The implementation is independent of Travel Ruter and of the Places pilot scripts;
  Places evaluations are untouched.
