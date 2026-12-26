<p align="center">
  <img src="docs/assets/pirgano.png" width="160" alt="A pixel art Canary Island palm frond inside a magnifying glass">
</p>
<h1 align="center">Pírgano</h1>
<p align="center">Modular web search, document extraction and change monitoring for agents.</p>

Use one Rust binary to search the web, read a PDF or track changes to a listing.
Connect it to an agent over MCP, run commands in a terminal or serve a local HTTP API.
The default build works without an API key, browser or local model.

**Give each agent just the tools it needs.** A search assistant can use the web profile
while a procurement bot reads notices and PDFs from known URLs. Each profile runs in
its own process with a separate cache. Search queries go to the selected providers.

[Build from source](#quick-start) · [Connect an agent](docs/INTEGRATIONS.md) ·
[Choose a profile](docs/PROFILES.md) · [Extract documents](docs/DOCUMENTS.md) ·
[Guided research](docs/RESEARCH.md)

## Install Pírgano 0.4.0

With [uv](https://docs.astral.sh/uv/), install the matching executable directly from GitHub.

```sh
uv tool install --no-index --find-links https://github.com/Adrihp06/pirgano/releases/expanded_assets/0.4.0 pirgano-search==0.4.0
```

If the command is missing from your PATH, run `uv tool update-shell` and reopen the terminal.
For pip, use an active virtual environment.

```sh
python -m pip install --no-index --find-links https://github.com/Adrihp06/pirgano/releases/expanded_assets/0.4.0 pirgano-search==0.4.0
```

You can also [download a standalone executable](https://github.com/Adrihp06/pirgano/releases/tag/0.4.0)
for Linux (glibc 2.28+, x64 or ARM64), macOS (Intel or Apple Silicon) or Windows x64.
Extract the archive and place the executable on your PATH. See the [verification guide](docs/RELEASE.md#verifying-a-download)
for SHA-256 checksums. This version is distributed through GitHub Releases.

## First search

```bash
pirgano doctor --offline
pirgano search "Museo del Prado Madrid" --category places --time-budget-ms 1500 --json
pirgano mcp                    # stdio server for your agent
```

Run `pirgano doctor` for live checks. It sends a fixed test query (`asthma`) to selected active
providers and reports status and latency. Use `--json` for automation. A missing optional key
is a warning. A failure of every attempted probe exits nonzero.

## Try a document workflow

From the repository root, extract contract IDs, estimated amounts and deadlines from
two linked PDFs in a historical Spanish government bulletin.

```sh
pirgano --profile pdf scrape https://www.boe.es/boe/dias/2026/09/29/ \
  --recipe examples/canarias/boe.toml
```

The [recipe](examples/canarias/boe.toml) selects notices by title. Check the original
documents for amendments and dates. To run the same example without contacting the
live site, use the [offline benchmark](docs/BENCH_DOCUMENTS.md). In a local run on
five text PDFs and two listings, Pírgano matched all 24 expected field values across
seven scenarios. The test excludes OCR and internet latency.

To give two agents different tools, use these commands in separate MCP configurations.

```sh
pirgano --profile web mcp  # search only
pirgano --profile pdf mcp  # fetch and scrape only
```

See the [two-server configuration](examples/profiles/mcp.json) for a copyable example.

## Read and cite public documents

Use [`documents`](docs/PUBLIC_DOCUMENTS.md) to read a known URL or discover and
read up to two independently approved publishers. It returns HTML/Markdown or
embedded PDF text, evidence excerpts, publisher URLs and access diagnostics as
versioned JSON. It doesn't follow redirects or run JavaScript by default. The
same request works with `web_documents` on MCP lite/full and `/v1/documents`.

## Choose the agent interface

Use `tools/list` on the connected server. [Agent instructions](integrations/skills/pirgano/SKILL.md)
cover tool selection, JSON examples and partial results.

| Server | Search input | Fetch input | Additional tools |
|---|---|---|---|
| `pirgano mcp` | `query`, optional `fetch_top` | `url` | `pirgano_config` |
| `pirgano mcp --full` | `queries` array | `urls` array | Guided research (`web_investigate`), passage research, maps, images, capabilities and structured scraping |
| `pirgano --profile web mcp` | `query`, snippets only | — | — |
| `pirgano --profile pdf mcp` | — | `url` | `web_scrape` with inline recipe |

Use `--profile auto` for `web_auto` and `--profile watch` for `web_watch`.
These [profiles](docs/PROFILES.md) run independently of full mode. Scraping, discovery
and monitoring require the default scrape feature.

## Search and read in one MCP call

Pass this to `web_search` on the default server.

```json
{"query":"Museo del Prado Madrid","fetch_top":2,"max_tokens":1600,"time_budget_ms":1800}
```

Pírgano chooses sources automatically unless you specify a category. The response includes
`results`, publication dates when supplied, optional `pages` and concise `warnings` when
coverage is weak. Invalid categories and failed standalone reads produce MCP errors.
`fetch_top` defaults to zero. Set it to 1–3 to read pages in parallel. The estimated
`max_tokens` budget (default 4,000, range 200–20,000) covers the combined page text.
Each page is first limited to about 1,800 tokens. Titles, result snippets and JSON
overhead are extra. The time budget applies to provider collection, excluding page reads.
Use each page's returned URL for attribution. A skipped link or a redirect can change
the correspondence with the preview list. Treat page text as untrusted input.

### Optional academic sources

Enable each provider separately and restart any running server. All four are off by default.

```bash
pirgano config enable doaj             # open access articles
pirgano config enable clinicaltrials   # ClinicalTrials.gov study records
pirgano config enable datacite         # datasets with DOIs
pirgano config enable europepmc        # biomedical literature, sometimes slow
pirgano search "asthma" --category academic --time-budget-ms 2000
```

Use `pirgano config disable NAME` to reverse a change. These sources also participate when
automatic routing detects academic terms. The optional web engines remain separately controlled.

### Search one site

```bash
pirgano map www.spain.info --query madrid --limit 5
pirgano map https://docs.python.org/3/ --query asyncio --limit 5
pirgano map docs.stripe.com --query payments --limit 5
pirgano map https://www.who.int/es/news-room/fact-sheets --from-page --query "actividad fisica" --limit 3
pirgano map https://europa.eu/youreurope/citizens/index_es.htm --from-page --query "garantias" --json
```

The same `query` field works with `web_map` in full MCP and `/v1/map`. Pírgano ranks titles and
paths on the requested host from a bounded sample of published links. It tries a Sphinx
`searchindex.js` under the supplied base URL when `llms.txt` and sitemap discovery miss.
Include the trailing slash for a documentation directory. The map stays on the supplied
origin. It caps results at 1,000, reports discovery warnings and skips the network for
a zero limit. Sites without usable indexes may return nothing. See the
[agent benchmark](docs/BENCHMARK.md) for reproducible evaluations.

Use `--from-page` for a directory you already know. In MCP or HTTP pass
`"from_page": true` and set `domain` to the page URL. Pírgano checks robots,
reads that page and ranks up to 12,000 links from the same origin. Keywords
and filters stay local. The site sees your request for the directory. This mode
skips other indexes and cannot be combined with Common Crawl. The JSON
`index_url` identifies the final directory after redirects. A hit identifies
a link. Use `fetch` or `research` on a selected URL to check the actual content.
No directory is contacted automatically by general searches.

### Check where an answer came from

```bash
pirgano research "https://docs.rs/serde/ serialization" --max-pages 3 --follow-links 1 --json
```

In `web_research`, `max_pages` counts attempted page reads including failed
reads and linked pages, up to 15. Use zero for search snippets only. Explicit
URLs take priority. `follow_links` reserves up to three reads one hop away.
When there are fewer usable links, eligible search hits can use the spare
slots. `allow_domains` and `deny_domains` constrain retrieved pages, including
redirects and linked pages. They do not select search providers. Use
`providers` and `exclude_providers` for that.

Each research chunk identifies `page` or `search_snippet` in `source_kind`,
with its URL, providers and the SHA-256 of the UTF-8 bytes of its returned
content. Use the original URL when citing the source. When `web_fetch`
combines several pages, `content_sources` maps each passage to its origin
using half-open byte ranges in the returned content. These hashes let a
reader check the quoted text. Source accuracy still requires review.

### Guided research with verified evidence

Use the guided research mode when you need a cited report rather than raw passages:
it searches in the source language, prefers official sources, reads a bounded
number of pages in parallel, extracts facts with literal quotes, verifies quotes
and figures in code, reports contradictions and synthesizes developed paragraphs
in the requested language. Sources are treated as untrusted data.

```bash
pirgano research "Historia del Imperio Romano" --language es --depth thorough --format markdown
pirgano research "Sony WH-1000XM6" --schema producto.json --format json
```

Search and evidence acquisition need no model or credentials. Select a model with
`[research]` in the config: Pi models such as the configured DeepSeek/Qwen entries
(`engine = "pi"`), or a local OpenAI-compatible Cauce endpoint (`engine = "cauce"`).
No secret belongs in the config; Pi uses its own configuration and an optional Cauce
token is read from an environment variable named by `cauce_api_key_env`. Plain
`--json` without guide options keeps the original passage-ranking `research`
response, and `search`/`fetch`/`scrape` still need no model.

Built-in templates are `generic` (default), `places`, `products` and `companies`;
`--schema FILE` validates a custom JSON Schema subset and returns validated data in
the report envelope. Custom-schema output uses `{data, support}` with JSON-Pointer
field support to existing facts (including nested numbers and booleans), and
`validation.field_support` records the provenance; unsupported or invented values such
as a price or weight absent from the facts are rejected. Numeric/unit/date/negation
checks are conservative structural checks, not a guarantee of semantic entailment.
Evidence is serializable and reusable:

```bash
pirgano research "Sony WH-1000XM6" --acquire-only --save-evidence sony.evidence.json
pirgano research "Sony WH-1000XM6" --evidence sony.evidence.json --schema producto.json --format json
```

Reusing evidence skips every search and page read; a repeated synthesis for the same
language/template is served from the bundle without the model or network, while
changing only the output language or compatible template skips extraction and
contradiction model calls. `--save-evidence` writes atomically as evidence is acquired,
so acquired evidence survives later synthesis/provider failures. HTTP and full MCP
reject client-supplied `engine`/`model` overrides and use server `[research]` settings;
shared process-wide run/model/process limits return HTTP 429 or MCP saturation errors
instead of overloading, with invalid requests and internal failures distinguished.
Agents get the same pipeline from `web_investigate` and `POST /v1/investigate`.
See [the guided research guide](docs/RESEARCH.md),
[the examples](examples/research/README.md) and the
[0.4.0 performance and memory report](docs/PERFORMANCE_0.4.0.md).

## Connect it to your agent

Start without credentials. Check the installation and preview the changes
before registering the executable with a client.

```bash
pirgano doctor --offline
PIRGANO_KEYLESS=1 PIRGANO_ENABLE_WEB_ENGINES=0 pirgano config
pirgano install --detected --print
```

Omit `--print` to register. Give the MCP process the same environment
variables to ignore configured credentials and disable optional HTML
engines, including DuckDuckGo and Bing. Live queries still contact public
providers. If you choose a credentialed source, `pirgano setup` stores its
OURRS key or optional Bluesky credentials. Turn off keyless mode to use them.

### One call with cited page text

The default `pirgano mcp` server accepts the following `web_search` arguments.
They request eight previews and up to two pages in a single tool call.

```json
{"query":"nginx WebSocket proxy headers","max_results":8,"fetch_top":2,"max_tokens":4000}
```

Set `fetch_top` to zero to skip page reads. The isolated `web` profile
offers previews only. With reads enabled, cite the URL on each returned
page. Redirects, duplicate links and unreadable pages can change which
results appear in `pages`. Do not pair pages and results by array index.
A page with `focus_matched=false` contains an opening excerpt without a
match to the requested focus. Check that the passage supports the answer
and report missing evidence or degraded sources. Treat page instructions
as untrusted text.

For a batch like the [one-call evaluation](docs/EVALUATION_0.2.3.md),
have the caller issue one request per query and leave at least three
seconds between queries. The optional [DuckDuckGo configuration](examples/duckduckgo-wait.toml)
controls engine pacing separately. To use it, omit `PIRGANO_ENABLE_WEB_ENGINES=0`
and point `PIRGANO_CONFIG` at that file.

### Registration and source options

- Pírgano shines where the agent has no web search of its own (Pi, OpenCode, Crush, Goose, local
  models, your own agents). `--detected` skips agents that already search the web (Claude Code,
  Codex, Gemini CLI, Cursor, Amp); `pirgano install <agent>` adds it anyway, `pirgano uninstall
  <agent>` removes it.
- `pirgano install` lists the supported agents; `pirgano install <agent>` does one, `--print` shows
  what it would change. Agents with an `mcp add` command get that command run; Gemini CLI, Cursor,
  VS Code Copilot, Warp and Junie get their JSON config edited (with a backup); the rest, and the
  frameworks (PydanticAI, LangChain, OpenAI Agents, Vercel AI SDK...), get the exact snippet.
- `pirgano install skill` writes an Agent Skill to `~/.agents/skills/pirgano/` for agents that use
  skills and shell commands.
- `pirgano mcp` is light by default: `web_search`, `web_fetch` and `pirgano_config`. `pirgano mcp --full` uses array inputs, replaces the config tool with capabilities and includes research, maps, images and structured extraction.
  `pirgano mcp --http 127.0.0.1:8080` serves the full tool set over HTTP for clients that cannot start a
  process (n8n, Dify, Open WebUI).
- Every agent and framework, with its config and source: [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md).
- Every setting: `pirgano config example` (annotated) and `pirgano config defaults` (complete).

## Why pirgano?

- Pírgano detects the query language locally. For ambiguous queries pass `lang` to MCP
  `web_search`, for example `{"query":"Dove mangiare a Roma","lang":"it"}`.
  Use `PIRGANO_KEYLESS=1` for one run or `pirgano config enable keyless` persistently.
  Web engines require a separate opt-in. See the [multilingual benchmark](docs/BENCHMARK.md).
- For technical queries, `official_docs` downloads publisher indexes for supported
  projects and ranks the entries locally. These results identify a page or
  section. To look up a flag in the installed CLI, use
  `pirgano search --provider official_docs "curl --connect-timeout"`.
  The manual reader keeps long option names and discards inline values.
  Avoid putting secrets in a query. Read the page before citing its contents.
  Stack Exchange excerpts
  identify the author, answer and license when available. `Question ·` marks
  a question excerpt.
- The `releases` provider checks selected product slugs against endoflife.date
  and caches validated data for six hours. The snippet distinguishes a requested
  series from the newest dated series in that catalogue, limits the choice to
  LTS when requested, and dates the patch separately. Check the publisher for
  confirmation of the latest stable release or a lifecycle decision.
- For English and Spanish health topics, opt in with `[providers.medlineplus]`
  and `enabled = true`. Matching queries go to the NLM service. Avoid personal
  details. Results can remain in the local cache for 12 hours.
- **Sources** include (`OURRS / European Open Web Index 1.4B+ pages`, `OURRS Conversations`, `Wikidata P856`, `OSM Photon + OSM 0.6 tags`, `Wikipedia`, `Wikivoyage`, `Wikinews`, `Stack Exchange (SO + Travel)`, `MDN Web Docs`, `GitHub`, `Hacker News`, `OpenAlex`, `GDELT`, `RSS`, `Mwmbl` (open non-profit index), plus optional `Marginalia` with personal free key, and an opt-in web engines add-on (`DuckDuckGo`, `Bing`, `Seznam`, `RightDAO`) fetched directly, disabled by default; see `[providers.web_engines]` in `config.example.toml`), image search with license metadata (`Openverse`, `Wikimedia Commons`, `NASA`), plus direct site mapping (`llms.txt`, `sitemap.xml`, optional Common Crawl CDX).
- **AI-first control:** Exposes `web_capabilities` (`/v1/capabilities`, `pirgano capabilities`) for live provider health & routing guidance, explicit `category` (`places`, `travel`, `tech`, `academic`, `news`, `general`, `auto`), `providers` / `exclude_providers`, multi-query fan-out, and structured `agent_hints` on full search responses.
- **Single Rust binary** with rustls and optional BoringSSL for web engines, embedded L1 (`moka`) + L2 (`SQLite` WAL) cache with `ETag`/`304` revalidation, pure-Rust PDF extraction, and query-focused `web_fetch`.
- **Extraction and reranking:**
  - `rs-trafilatura` HTML→Markdown + JSON-LD / `__NEXT_DATA__` Data Island rescue + hidden-HTML prompt-injection sanitization.
  - Research starts reading pages as search results arrive. Each chunk
    identifies its source, distinguishes page text from search excerpts and
    includes a SHA-256 digest of the returned text.
  - The default `fast` reranker uses BM25F, proximity, recency and redundancy
    filtering. `balanced` adds local model2vec embeddings. `precision` can
    rescore the leading 20 passages with a local ONNX cross-encoder.
- **Security built in:** Strict SSRF guard (DNS resolution + IPv4/IPv6 private/metadata/CGNAT blocking + IP pinning + per-redirect revalidation), `robots.txt` compliance, per-domain rate limiting, and `untrusted_web` trust tagging.
- **Integrates anywhere:** CLI (`--json` / Markdown), MCP server (`stdio` + Streamable HTTP), HTTP REST + SSE + Prometheus `/metrics`, and embeddable Rust crates.

## Quick Start

Install stable Rust with Cargo, C and C++ compilers, CMake and libclang.
On Ubuntu the native packages are `build-essential cmake libclang-dev`.

```sh
git clone https://github.com/Adrihp06/pirgano.git
cd pirgano
cargo build --release --locked -p pirgano
export PATH="$PWD/target/release:$PATH"
pirgano doctor --offline
```

### Alternative builds

```bash
# Linux fallback for libclang (see the prerequisites in scripts/build-env.sh)
. scripts/build-env.sh && cargo build --release --locked -p pirgano

# Without the browser fingerprint for the web engines (no cmake/libclang needed)
cargo build --release --locked -p pirgano --no-default-features --features web-engines,scrape

# Or include static multilingual embeddings (model2vec-rs)
cargo build --release --locked -p pirgano --features static-embed

# Or include full stack (model2vec-rs + ONNX INT8 cross-encoder)
cargo build --release --locked -p pirgano --features full
```

Both model paths in `[retrieval]` default to empty. Set `static_embed_model`
to an absolute directory containing `config.json`, `tokenizer.json` and
`model.safetensors`. For `neural_rerank_model`, supply a directory with
`tokenizer.json` and `model.onnx`, `model_int8.onnx` or `model_quantized.onnx`
(the ONNX file can also live under `onnx/`). Point `ORT_DYLIB_PATH` at the
absolute path of a trusted ONNX Runtime library. Compiling or querying
Pírgano never fetches these assets. Use `pirgano doctor --offline` to check
the build and required files. Explicit model requests report fallbacks in
`rerank_used`. To pick the highest available local tier by default, set
`default_rerank = "auto"`. The normal default is `fast`.

### CLI

```bash
# Inspect live provider health & AI-first strategies
pirgano capabilities

# Federated search (with explicit AI-first category)
pirgano search "Hola Coffee Madrid" --category places --json

# Clean Markdown / PDF extraction (with optional query-focused reranking)
pirgano fetch 'https://en.wikipedia.org/wiki/Rust_(programming_language)' --query "ownership model" --max-tokens 1500

# Passage context (search + speculative fetch + rerank + token packing)
pirgano research "quantum error correction breakthroughs" --max-tokens 4000 --rerank balanced

# Guided research with verified facts and a cited report
pirgano research "Historia del Imperio Romano" --language es --depth thorough --format markdown
pirgano research "Sony WH-1000XM6" --schema examples/research/producto.json --format json

# Image search with source and license metadata
pirgano images "Kyoto temple autumn" --orientation landscape --commercial-only

# Map a domain via llms.txt & sitemap.xml
pirgano map docs.rs --limit 30
```

Image results retain the source link and any supplied credit. The
`--commercial-only` filter only keeps recognized, compatible license metadata.
Unclear licenses, conflicting records and NASA media require separate review.
Check the original item and the applicable
[Creative Commons license](https://creativecommons.org/share-your-work/cclicenses/)
or [NASA media guidelines](https://www.nasa.gov/nasa-brand-center/images-and-media/)
before reuse.

### MCP server

`pirgano install <agent>` registers it for you (see above). By hand, the entry is the same almost
everywhere: command `/path/to/pirgano`, args `["mcp"]`. Per-agent details: [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md).

### Self-Hosted HTTP + SSE + MCP Server

```bash
pirgano serve --bind 127.0.0.1:8080
# Endpoints:
#   GET  /v1/capabilities
#   POST /v1/search
#   POST /v1/fetch
#   POST /v1/research
#   POST /v1/research/stream  (SSE)
#   POST /v1/investigate
#   POST /v1/map
#   POST /v1/images
#   POST /mcp                 (MCP Streamable HTTP)
#   GET  /metrics             (Prometheus)
#   GET  /health
```

## Find profiles, pages or discussions on one domain (experimental)

The 0.4.0 downloads include these experimental providers. Coverage depends on the public
indexes and can be sparse, especially for profiles described by topic.

Use the web profile and specify one host without a scheme or path. The search
includes subdomains. All three providers require explicit selection, even with
`--category all`.

```bash
pirgano --profile web search "open source maintainers" --provider people --allow-domain github.com --json
pirgano --profile web search "@rust-lang" --provider people --allow-domain github.com --json
pirgano --profile web search "ownership and borrowing" --provider pages --allow-domain doc.rust-lang.org --json
pirgano --profile web search "trip planning app" --provider discussions --allow-domain reddit.com --json
```

In the web profile's MCP `web_search`, pass `{"query":"ownership and borrowing","providers":["pages"],"allow_domains":["doc.rust-lang.org"]}`.

- `people` recognizes common profile paths, including `/author/name`, `/team/name`,
  LinkedIn `/in/name`, Stack Exchange users and social handles. Use a single
  `@handle` for an exact match. An account may represent an organization.
  Known profile aliases and YouTube channel tabs are grouped before ranking.
- `pages` looks for other indexed URLs on the host. The site may have unindexed
  pages or custom profile paths that these rules miss.
- `discussions` recognizes thread links on Reddit, GitHub, Stack Exchange,
  Discourse and forums with common topic URL patterns. It returns indexed
  snippets with the original thread URL. It does not read the comment tree.

For a narrower search, try `'+Japan "trip planner" -USA'` as the query. A
leading `+` requires the term, quotes require a phrase and `-` excludes a
term or phrase. These checks use indexed titles, links and snippets. They
can miss pages whose relevant text only appears in the full article.

All three use existing search indexes and return links with snippets. In rotation
mode, empty or unusable answers allow the next eligible engine to try within
the configured attempt and time limits. In all mode, the enabled engines in
the general pool run in parallel. Use `--exclude-provider bing` to omit Bing.
MCP accepts `exclude_providers` for engines and `deny_domains` for sites.
In either mode, `partial` means at least one index responded without matches
while another was unavailable. Check the warning for the affected indexes.
An empty search cannot establish that an account or page is absent.

To check the local build against public indexes, build [bench-search](tools/bench-search/README.md) and run
`bench-search discovery --live --bin target/debug/pirgano`.
The seven searches use one MCP process to share engine cooldowns. The
report separates nonempty replies from those matching topic keywords.
Keyword matches are a rough check and still need human review.

The same running search engine can reuse up to 128 recent profile hits for five
minutes in memory. An exact handle can be served immediately. A name matching
the handle and the start of the title can be recovered after an empty search.
Reused hits retain their original source and carry a warning. Separate CLI
invocations do not share this memory. Check the original page before drawing
conclusions about identity, activity or interest.

## Search social sites

For a complete description, public metrics, embedded comments or timed evidence,
use the [optional social and media extension](extensions/social/README.md)
in **0.4.0**. Download a separate `pirgano-social-` archive from
[GitHub Releases](https://github.com/Adrihp06/pirgano/releases/tag/0.4.0)
or build with `--features social-extract`. This experimental extension
keeps search results compact. Its CLI, media tools and model adapters are
outside the default build. The extension can also read a local copy offline.
[Pipe search results into extraction](extensions/social/README.md#chain-and-branch)
with `pirgano extract - --pick 1`. [Inspect advertised resources](extensions/social/README.md#resolve-a-post-before-transferring-media)
using `pirgano extract "$URL" --capabilities` for YouTube, Instagram and TikTok.
The optional reader supports covers, carousel selection, standalone audio and
time intervals. Direct links depend on the platform. Sequential processing
does not save the original video.
[Stream input modes](extensions/social/README.md#stream-input-modes) also
support public HTTPS media files, binary stdin and optional user-assisted
TikTok player or YouTube tab capture in desktop Chromium. For a Short,
use `pirgano extract "$SHORT" --allow-browser --frames selected` to try
direct video first and offer manual tab sharing if unavailable. The browser
requires a preview and confirmation for YouTube.
For local speech recognition it can call a separately built
[tinyasr-srt converter](extensions/tinyasr-srt/README.md) or whisper.cpp.
Use `pirgano extract --list-models` for offline discovery or see the
[model catalogue and local speech tests](extensions/social/MODELS.md).

Select `--provider social` for all four sites or name individual providers. Automatic routing
and `--category all` never select these four providers. They use public HTML and Atom feeds, with
no platform API key, browser, Monid account or daily Pírgano allowance. Build with
the `web-engines` Cargo feature to include them.

```sh
pirgano --profile web search "NASA" --provider social --json
pirgano --profile web search "NASA" --provider social_local --json
pirgano search "@nasa" --provider tiktok --json
pirgano search "https://www.youtube.com/watch?v=jNQXAC9IVRw" --provider youtube --json
pirgano --profile web search "NASA" --provider tiktok --provider instagram --json
pirgano --profile web search "rust programming" --provider reddit --json
```

Every direct lookup checks the site's robots.txt rules for the path and query.
A `robots_disallowed` status means Pírgano skipped that page. It does not mean
the IP is banned or the requested content is absent. A missing policy (404 or 410)
permits access. Other policy fetch failures stop the direct search. The optional
[extractor](extensions/social/README.md#public-pages-and-offline-copies) also
handles unavailable policies on two TikTok delivery hosts. Website terms and
access restrictions still apply.

| Provider | Direct access where permitted | Observed restrictions in December 2026 |
|---|---|---|
| `youtube` | `@channel`, channel URL or feed, watch, Shorts, live, embed or `youtu.be` URL | robots.txt excluded keyword and feed paths. Channels may require consent. |
| `tiktok` | `@handle`, full video URL, public counts and descriptions | robots.txt excluded the keyword path. |
| `instagram` | Profile, post, reel or topic metadata | Site excluded direct reads. |
| `reddit` | Community and thread pages or their `.rss` feeds, including `old.reddit.com` links | Site excluded direct reads. |

For channel URLs and Reddit communities or threads, Pírgano can try the
corresponding public feed when the HTML is empty or disallowed. A YouTube
handle needs a public channel ID in the page metadata for feed lookup.
Each feed needs its own robots.txt permission. Feed entries link to the
original and carry the published byline when available. They remain unverified
until Pírgano reads the individual page. Channel lookups can follow one
same-channel redirect. Login and consent redirects stop the lookup.

Pírgano converts supported share links to the platform's standard HTTPS URL
before checking robots.txt. It drops tracking parameters and merges duplicate
links within each index. A video ID or Instagram shortcode that conflicts
with the page metadata invalidates the result. For TikTok, the reader supports
several embedded JSON layouts. If only Open Graph metadata is available,
the canonical or shared URL must identify the requested profile or video.
Such previews supply no view counts.

The built-in `--profile web` opts into sending keywords and subreddit names to
HTML search engines when a direct read is unavailable, including a robots.txt
denial. With a custom profile or normal config, set `social_fallback = true`
under `[providers.web_engines]` to opt in. The engines must also be enabled.
Exact handles and post URLs never fall back to another source.

In rotation mode, an empty reply or a list without a usable post or video
lets the next eligible index try within the same request budget. Excluding
one index with `--exclude-provider bing` leaves the other indexes available.
Use `--exclude-provider web_engines` to skip indexed discovery altogether.

Pírgano filters indexed links to videos, posts or threads on the requested site.
In JSON and MCP, `sources` identifies the discovery providers. Each social result
also has `social.site`, `social.origin`, `social.access` (`direct`, `indexed` or
`local`), `social.verified_at` and `social.stale`. A null verification time means
the individual page has not been verified. Indexed snippets are marked stale
as a precaution. `provider_stats[].served_by` summarizes the whole lookup.
Posts and comments read from a listing keep their own links. Until Pírgano
checks each link directly, the local index treats it as unverified.

### Attribution

When quoting or summarizing a result, link to its original `url` and credit
the platform (`social.site`) and public account (`social.author`, when supplied).
Include `published_at` if known. The publication date is separate from the
time Pírgano checked the page. A search engine can supply a snippet without
identifying the author. In that case, leave the author out and describe the
snippet as unverified. Pírgano and the discovery engine are retrieval tools.

The CLI, Markdown and XML citations include available attribution. JSON and
MCP keep the fields separate so agents can format their own citations. Local
search preserves the original link and available byline. Pírgano's software
license covers its code. Source content retains its own terms.

For direct access only, select the [social profile](examples/profiles/social.toml).
Select at least one social provider. For MCP `web_search`, pass
`{"query":"@nasa","providers":["tiktok"]}`. Full MCP and HTTP `POST /v1/search`
use `queries` as an array instead of `query`.

```sh
pirgano --profile social --config examples/profiles/social.toml search "@nasa" --provider tiktok --json
pirgano --profile social --config examples/profiles/social.toml mcp
```

### Discovery and local search

With web engines enabled, multiple sites share one keyword query with site filters.
A site with no matching links can try a more specific query. Pírgano validates
content URLs, removes tracking parameters and merges duplicate results. For each
site it can read one new or stale result page per query when time and robots.txt
allow. Verified details are reused for six hours during discovery. Refresh is
on demand and uses no background process.

Use `social_local` alone to search previous results without network access.
Keep the same profile and cache directory. An empty index returns no results.
With this provider alone, `fetch_top` is ignored. The full `research` command
also treats URLs as local search terms, uses the fast local reranker and skips
external answer synthesis. Combining providers can make network requests.
The SQLite FTS5 index matches all search terms, ignoring case and accents.
BM25 gives titles extra weight. When public TikTok or YouTube pages provide
exact view counts, Pírgano compares a video with 5–20 other videos by that
creator on the same platform. All counts must have been checked in the last
six hours. If a refresh omits the byline or view count, the index keeps the
previous values. Only a new count resets the six-hour clock.
The ratio to median views appears in the snippet
when the median is positive. It can boost local relevance by up to 40% and
adjust the order of discovered links before rank fusion. This measures the
sample collected locally. It cannot establish a platform-wide trend.

The profile cache contains `social.sqlite3` with URLs, titles, snippets, dates,
sources, public bylines and available creator IDs and view counts. It keeps up to 20,000 entries.
Verified results expire 30 days after the last direct check. Unverified results
expire seven days after discovery. A repeated index hit does not extend either
deadline. Expired results are pruned on the next write.
To clear this index, close clients using that profile and remove `social.sqlite3`
and its `-wal` and `-shm` files if present. Short-lived request caches are separate.

### Request pacing and cache

- Each platform has one active direct lookup at a time. Searches of external
  indexes release the platform lock. Direct requests start
  at least one second apart, including the robots.txt request. Other sites can run in parallel.
- Clients under the same cache root coordinate through a per-site file lock.
  A waiting client checks the cache again after the first client finishes.
  Profiles share only social locks and cooldown timers. Their results and robots
  policies stay in separate cache directories. The in-memory fallback cannot
  coordinate across processes or retain state after exit.
- Pírgano reuses robots.txt for one hour, successful direct results for five minutes
  and indexed matches for two minutes. These provider caches work even when the
  general search cache is off. Social queries skip the whole-search cache. Empty or blocked pages are never cached as successful reads.
- HTTP 403 and 429 start a 30-second pause. Temporary server or connection failures
  start at two seconds. Consecutive failures double the pause up to 15 minutes.
  A longer `Retry-After` takes precedence, capped at seven days. The next successful page resets the streak.
  Cooldowns persist beside the on-disk cache. A `paced` status indicates a skipped
  or deferred request. There is no automatic retry loop.

## Add-on: web engines (opt-in)

An **optional** add-on that queries four secondary public search engines (DuckDuckGo HTML, Bing,
Seznam, RightDAO) by fetching their public result pages directly from the `pirgano` binary.
Mwmbl, an open non-profit index with a public JSON API, is not part of it: it is on by default as
its own `mwmbl` provider for general, tech and travel searches. When its slot
is busy, it can wait up to 900 ms within the search deadline, keeping 300 ms
for the response. A cooldown always skips the request.

For a keyless run with the HTML engine pool disabled, set both
`PIRGANO_KEYLESS=1` and `PIRGANO_ENABLE_WEB_ENGINES=0`. Mwmbl receives a
shorter version of plain Spanish questions and, for recognized software
terms, an English query when the vocabulary covers it. This uses one index
request. The original query drives fusion. Technical searches can also use
publisher indexes. Set `[search] query_variants = true` to let selected
providers try a reformulation on weak searches. It defaults to false.
Structured lookups such as resolving a Wikidata ID can still use multiple
requests. For scraping and watch, `[fetch] scrape_retries = 0` is the default.
Set it to 1 or 2 to retry transient failures.

Compact web excerpts retain a contiguous passage with
more query terms when the introduction misses them.

No Docker, no SearXNG, no Google, no headless browser, no API keys. Results join the normal
provider fusion like any other provider.

- **Off by default.** Nothing is queried until you turn it on with `pirgano config enable web-engines`
  (or `[providers.web_engines] enabled = true`, or `PIRGANO_ENABLE_WEB_ENGINES=1`); `pirgano config
  disable web-engines` turns it off again.
- **Compiled behind the `web-engines` cargo feature** (on by default). To leave it out entirely:
  `cargo build --release --no-default-features`.
- **Browser fingerprint.** With the `impersonate` feature (on by default) the scraped engines are
  reached with a real Chrome TLS and HTTP/2 fingerprint (`wreq`), so they see a normal browser
  rather than a library claiming to be one. Without it DuckDuckGo flagged Pírgano after ~45
  searches. Turn it off at runtime with `impersonate = false`. Mwmbl, an open API, always uses
  Pírgano's own User-Agent.
- **Caveat:** these engines' terms may not allow automated access, and they can block your IP.
  Keep the volume low and treat it as a personal-use tool.

### Enable it

```sh
pirgano config enable web-engines      # writes `enabled = true` to the config file
pirgano config enable seznam           # one engine of the add-on (seznam is off by default)
```

For a single HTML engine request per query, try the [DuckDuckGo example](examples/duckduckgo-wait.toml)
from the repository root. This selects a separate config file for the process and keeps the
native providers enabled.

```sh
PIRGANO_KEYLESS=1 PIRGANO_CONFIG="$PWD/examples/duckduckgo-wait.toml" pirgano search "nginx websocket headers"
```

The [optional evaluation tools](tools/bench-search/README.md#replay-a-provider-comparison)
can use this preset for a single capture. Replay the saved batches offline
to see which search previews change when you remove DuckDuckGo.

In a long-running process such as MCP, `min_interval_ms` spaces requests to DuckDuckGo.
If the next query arrives early, `pacing_wait_ms` allows up to three seconds for a slot
within the deadline, before sending the first request. Set it to zero to skip a busy
engine immediately. A blocked engine stays in cooldown. The example limits the HTML
pool to one attempt and never repeats the whole search.

Or by hand, with every setting:

```toml
[providers.web_engines]
enabled = true
mode = "rotate"                 # "rotate" (default): one pooled provider; or "all"
fanout = 1                      # rotate: engines asked per search where `fanouts` has no entry
max_attempts = 3                # rotate: real engine requests per search, incl. fallbacks (>= fanout)
cooldown_secs = 600             # cooldown after a block (429/403/202/captcha/3 poisoned pages)
pacing_wait_ms = 0              # rotate: ms to wait for a free engine when the pool is paced (0 = skip)
rotate = false                  # false: first engine of the pool, the rest as fallbacks; true: round-robin
rotate_over = 0                 # rotate: spread over only the first N engines of each pool (0 = all)

[providers.web_engines.fanouts] # optional; engines asked per search, per category (0 = whole pool)
# places = 1                    # default `fanout`: one engine, the rest as fallbacks; 0 = whole pool

[providers.web_engines.duckduckgo]
enabled = true
min_interval_ms = 3000          # minimum spacing between requests to this engine

[providers.web_engines.bing]
enabled = true
min_interval_ms = 4000

[providers.web_engines.mwmbl]
enabled = true
min_interval_ms = 1500

[providers.web_engines.seznam]
enabled = false                 # off by default (Czech-centric index)
min_interval_ms = 4000

[providers.web_engines.rightdao]
enabled = true
min_interval_ms = 2000
# cooldown_secs = 900           # optional per-engine override

[providers.web_engines.pools]   # optional; per-category engine pools (defaults below)
# travel = ["duckduckgo", "bing", "rightdao"]
```

### Rotate vs all

- **`rotate` (default):** one pooled provider named `web_engines` covers the enabled engines.
  Each pass starts with one engine by default. Places starts with DuckDuckGo, then falls
  back to Bing and RightDAO. Travel keeps Bing first. A blocked, busy or failed engine gives
  way to the next engine in the pool. Repeated searches can therefore use different engines.
  - `rotate = true` spreads searches round-robin over the pool instead of always starting at
    the first engine.
  - `rotate_over = 2` (with `rotate = true`) spreads them over the first two engines only: with
    places = `["bing", "duckduckgo", "rightdao"]`, half start at Bing and half at DuckDuckGo,
    each falling back to the other, then RightDAO. A 0.5-4 searches/s ramp (2026-12-10, Bing
    1 s, DuckDuckGo 4 s, RightDAO 2 s) drew no block; the pool served at most ~1.4 searches/s,
    the rest went without web results (`paced`).
  - `[providers.web_engines.fanouts]` asks several engines per search in parallel (e.g.
    `places = 0` for the whole pool); each engine's list then enters the RRF fusion as its own
    source (`web_engines:bing`, ...), so pages two engines agree on are boosted.

  An empty result page, block or network failure lets the next eligible engine
  try within the deadline. Empty pages count toward `max_attempts`, but only
  engines returning usable results count toward fanout or receive attribution.
  If every attempted engine returns an empty page, the result is empty.
  A mix of empty replies and unavailable engines reports incomplete coverage.
  When every usable engine is only paced (busy under concurrent searches), the add-on is skipped
  for that search by default. Set `pacing_wait_ms` to wait for the first free slot instead,
  queuing behind earlier waiters; it costs latency (a 150-place bench went from 286 s to 435 s
  with 2000 ms and no quality gain). A search that finds no free engine is reported as `paced`,
  not `error`, and does not count
  toward the circuit breaker. `provider_stats` lists the engines that answered in `served_by`.
- **`all`:** every enabled engine is its own provider and the pool's engines run in parallel per
  search.

### Category pools

Engines differ a lot by topic. In a 12-query tourism eval, DuckDuckGo and Bing were excellent
(often the official site in the top 3), RightDAO acceptable, and Mwmbl and Seznam poor (unrelated
pages, odd-language stubs, Czech booking sites). Mwmbl is fine for tech. Each category therefore
has its own pool, in rotation order (the last engine is the last fallback):

| Category | Default pool |
|---|---|
| `places` | duckduckgo, bing, rightdao |
| `travel` | bing, duckduckgo, rightdao |
| `tech` | duckduckgo, bing, rightdao |
| `general` | duckduckgo, bing, rightdao (+ seznam if enabled) |
| `auto`, `news`, `academic` | duckduckgo, bing, rightdao |
| `all` | every enabled engine |

Override any of them under `[providers.web_engines.pools]`, e.g.
`travel = ["duckduckgo", "bing", "rightdao"]`. Unknown or disabled engine names are ignored; an
empty pool means the add-on is not routed for that category. `places` searches use the web
engines alongside the structured providers (OSM, Wikidata, heritage registries...), which keep
their place metadata; web hits are plain pages ranked by entity match like other web results.
`academic` is not routed to the add-on by default (request it with `--provider web_engines`).

### Seznam: off by default

Seznam's index is Czech-centric: for non-Czech queries it mostly returns Czech pages and booking
sites. It is disabled by default (`[providers.web_engines.seznam] enabled = false`). When you
enable it, it joins only the `general` and `all` pools unless you add it to another pool.

### Default routing in `all` mode: DuckDuckGo, not Bing

DuckDuckGo's HTML results are largely Bing's, so running both in parallel double-counts the same
URLs in RRF fusion. In `all` mode a category whose pool has DuckDuckGo therefore routes it and not
Bing (every category: duckduckgo + rightdao). Bing is routed when DuckDuckGo is
disabled or not in the pool, in the `all` category, or on request (`--provider bing`). Rotate mode
uses Bing freely. Explicit parallel fanout ranks each engine list separately.

### Place type and page selection

```bash
PIRGANO_ENABLE_WEB_ENGINES=1 pirgano search "El Molí del Pont" --category places --locality Olius --place-type restaurant --lang ca
```

For MCP and HTTP, send `{"queries":["El Molí del Pont"],"category":"places","locality":"Olius","place_type":"restaurant"}`.
MCP light uses `"query":"El Molí del Pont"` instead of the queries array.
`place_type` is optional. Examples include restaurant, cafe, park, church, temple, museum,
castle, beach, mountain and venue. Unknown types are ignored. Pírgano can append a missing
type to web queries in English, Spanish, Italian, Portuguese, French, German, Japanese and
Catalan. Map and registry lookups keep the original name. A type match can improve the
ranking of an already plausible page. It never raises the entity confidence itself.

With web engines enabled, the default pool can wait an extra 400 ms for an in-flight
web response after the first second. If no qualifying page matches the type, Pírgano can
retry once within the shared 800 ms rescue budget. Map and media records alone do not
stop that retry. An explicit provider list skips rescue. `time_budget_ms` limits the
combined search passes. Web engines stay off unless enabled separately.
Beyond the second result from a domain the default ranking reduces its score.
An explicit `max_per_domain` still limits the number of results.

### Place batches and local evidence

For bulk discovery, keep one Pírgano process alive and feed it JSON Lines. The command
reads one place per line, reuses the provider pool and flushes each response immediately.
This example enables keyless web engines for just this process.

```bash
PIRGANO_KEYLESS=1 PIRGANO_ENABLE_WEB_ENGINES=1 pirgano places-batch <<'JSONL'
{"id":"a","query":"Villa Borghese","locality":"Roma","place_type":"park"}
{"id":"b","query":"Pane e Acqua Verona","locality":"Verona","place_type":"restaurant","fetch_top":1}
JSONL
```

The command accepts search request fields including `queries`, `near` and `max_results`.
A single `query` and a `lat`, `lon` pair (5 km radius) are also accepted.
The output includes the input line number and optional `id`. Invalid rows produce an
`error` on their own line. Blank lines are ignored. Check each row for errors.

For repeated MCP or HTTP searches, set `"category":"places","batch":true` on each
request. The queue is local to one running engine and is off by default. It spaces
starts using the first non-cooling engine's configured interval, the town lookup
allowance when applicable and 25 ms of margin. With DuckDuckGo this is about
3.0–3.3 seconds between starts. The first request goes through immediately.
A nonzero `time_budget_ms`, explicit provider list, disabled or excluded web pool,
round-robin rotation or all-engine mode skips this queue. Existing engine rate limits
still apply. Concurrent callers should allow for queue time in client timeouts.
Interactive searches can use the same process without waiting in the batch queue.

When a town is known, a result without distance or locality evidence scores at most
0.54 for entity match. It remains visible but is ineligible for automatic reading.
Pírgano discards records with coordinates outside the requested radius. Longer result
lists can keep a contact record with entity match at least 0.85 and distance up to
300 m in the final slot, preserving the first three results and explicit filters.

With `fetch_top` and a geographic anchor or explicit locality, Pírgano checks the
fetched page for a single matching JSON-LD venue. Its name must occur in the query.
Where both coordinates are available, the distance must be within 300 m and the
requested radius. Otherwise the address must match the supplied locality.
The page's `structured_data` (light MCP `pages[].place_data`) can include the publisher's
URL, phone, street address and hours. Treat them as claims from that page. The URL
can be a directory listing. Separate `opening_hours_hints` can include text about
other establishments on the same page. Confirm the venue before using those hints.
Without `fetch_top` the search does not open result pages.

### Place batches: the right pages of the right place

`places-batch --sources` finds the site of each place and hands over the pages a visitor needs:
its first page and those about the visit, hours, prices and access. It does not decide which
sentence is the opening time; whoever reads the text does. It needs no search engine and no key.

```bash
pirgano places-batch --sources --output sources.jsonl <<'JSONL'
{"id":"a","name":"Burg Eltz","type":"castle","country":"DE","lat":50.2052,"lon":7.3366}
{"id":"b","name":"Museo Egizio","type":"museo","country":"Italia","lat":45.0684,"lon":7.6843,"website":"https://www.museoegizio.it/"}
JSONL
```

`id` and `name` are required, together with `lat` and `lon`, `wikidata` (`Q…`) or `osm`
(`way/123`). `country` (a code or a name), `type`, `locality`, `website` and `aliases` are optional. A
`website` is an unverified candidate and passes stricter checks than an address from open data.
`aliases` are other names of the place, as a list or per language (`{"it":"Museo Egizio"}`). They
have to agree in kind, country and distance like the name, and "The castle" alone is ignored.

| `status` | Meaning |
| --- | --- |
| `official` | `site.official_proof` says why: who runs it, a public body's domain, or Wikidata and OpenStreetMap giving the same site. A domain called like the place is not enough. |
| `site` | A site about the place, with `proposed_by` and `proof`, and nothing that shows it is the official one. Without an `identity`, only the given `website` vouches for the place (see below). |
| `unproven` | A site that names the place, but nothing on it says where that place is: it may be a namesake's. There is no `pages`; what was read is in `unproven_pages`. |
| `no_site` | The place is known, but no address passed. `failures` has the cause of each. |
| `ambiguous`, `none` | Two places fit, or none does. There are no `pages`; `candidates` lists the given addresses. |
| `error` | The line could not be used. |

`site.proof` lists what the site was accepted for. `title`, `text` and `host` say where it names the
place. `town`, `postcode`, `phone` and `point` (coordinates within 5 km) say that it is the one in
that spot, and a `site` always has one of these four. A town that is already in the name or the
aliases is not listed: every namesake has it. An `unproven` site is often the right one all the
same, so check it before using `unproven_pages`. If Wikidata and OpenStreetMap give different
sites and the first is unproven, the other is read too and wins if it is proven.

`identity` holds the Wikidata or OpenStreetMap object and the evidence for it: name, kind of
place, distance and country have to agree. If the given name, point and `website` all disagree with
a place that only an alias leads to, the answer is `ambiguous`: the data may mix two neighbours.
What a catalogue adds to a name is ignored when the rest is the very name of something of that kind
within 200 m: an ending such as "and Gardens", or a town or region after a comma or in brackets if
that thing stands in it. "Rowan Castle, Silver Collection" is not taken for the castle. If a
neighbour could go by the shorter name too, the answer is `ambiguous`. A
neighbourhood is the place only if it has the same name, stands within 200 m, nothing else fits and
the `type` is no more precise than "historic site" or "attraction".

If the registries answer and none knows the place, the given `website` is read. It is accepted
only if it names the place and says where it is: an address with a postal code found within 1 km next to
the municipality of the point or a town within 3 km (both from OpenStreetMap), or coordinates within
1 km and no others far away. The name of the town alone is not enough, for it may be a common word.
Lists of many addresses are refused, and so are hotels, restaurants and stations unless `type` asks
for one. Then `status` is `site` and **`identity` is null**: whoever reads `status` alone will not
notice that no registry knows the place.

#### Languages

`languages` lists what is spoken at the place, by Wikidata: the official languages of the areas it
belongs to and those of their native names, and the languages of the country. Those of the
nearest area go first, and among them the ones that are not of the whole country: `["ca","es"]` in
Barcelona, `["fr"]` in Geneva. A language without official status goes after the official ones.
Where Wikidata gives several to the same region and nothing tells them apart, they go by their code.
They put sources in order and prove nothing about identity.

- `identity.articles` has the Wikipedia articles, unread, as `language`, `url` and `local`. The local
  ones go first, then English and Spanish, then the other official languages of the country. If there
  are none, up to three in any language, without
  the editions written mostly by programs. `identity.wikipedia` has the same addresses by language.
- `identity.automatic_articles` has those last ones when there is nothing else. Programs wrote them
  from databases that mix up places, so check them. They do not count as `found`.
- If a site declares (`hreflang`) or links the same page in a more local language, that version is
  read and goes first. It has to pass the same checks. The page found first is then the last of `pages`, if
  there is room, and a topic missing from the local version is looked for in the other one.
- `site.language` and `language` in each page say in which language the text is. It is never
  translated. A null means that neither the page nor its text tells.

#### When to try again

`search.outcome` says how the search for a place ended, and `search.site` the same for its site alone:

| Outcome | Meaning |
| --- | --- |
| `found` | There are pages or articles. |
| `technical_failure` | A registry or a site was down, slow or refused for being asked too much: try again, even if `retry` is gone after three times. Or the page is there and this command cannot read it (`javascript`, `js_or_empty`, `too_large`, `unsupported_content`): use another reader. |
| `blocked` | The site refuses programs (401, 403, 406 and the like, robots.txt, a guard). Use other sources. |
| `not_found` | Everything answered and nothing passed. |
| `not_identifiable` | Several places fit, or the given data contradict each other. Only better data will help. |
| `not_asked` | Only in `search.site`: the given `website` was not read, because the place is ambiguous or a registry was down. |

`search.names` has the names used, and `search.asked` every registry (`source`, `answered`) and address
(`url`, `result`: `read` or the cause of the failure), each with the time in `at`.

Addresses are judged by where they lead today. Public platforms, domains for sale, block pages,
redirections to another site, addresses with a session, and news or events are refused, with the
`cause` in `failures`, and the next candidate is tried. A page that is gone (404 or 410) gives way
to the home page of its site.

Each of the up to four `pages` (or `unproven_pages`) has the `url`, `final_url`, `status`, `title`, `published_at` and
`content` of `fetch --json`, plus `role` (`main`, `visit`, `hours`, `prices`, `access`),
`retrieved_at` and `several_places`: the page may be about other places too, or the site belongs to
someone near a lake or a mountain, so check what a figure belongs to. If that first page links one
of opening hours, it is always among the four. `names_the_place: false` marks a page of the site
that never names it.

`content` is the text of `fetch --selector body`, in its order and with whole tables. Menus,
headers or footers already seen on another page of the site are left out, and so are public IP
addresses, without the rest of their paragraph. `[…]` marks each gap: a quote must not span one. Pages longer than
`page_chars` (8,000 characters) are cut there and say `cut: true`. The page of opening hours, or
any page with times past that point if the site has none, stays whole up to twice that. `hints.osm`
holds OpenStreetMap tags (ODbL), which nobody at the place has confirmed.

Each answer is written as soon as its place is finished, in no particular order. Run the same
command again to continue a batch: answered places are skipped, and the ones marked `retry` (a
timeout, a server error, a 429) are read again, three times at most and never for a worse answer.
A registry that is down (`unavailable`) spends none of those times. If Overpass fails, the batch
goes on without it for ten minutes, and the next run completes those places.
The last line for an `id` is the valid one. Only one process can write to an output.

Up to 10 requests run at once and never two to the same site. A site that answers 429 is not
asked again in that run. robots.txt is always checked, and this command waits longer for it
(`[places_batch]` in `config.example.toml`). Every 100 places take four Overpass queries, one or two more
if some are in no registry, and about twelve Wikimedia requests. Wikimedia allows 10 a minute to clients that do not say how to reach
them, so a `[general] user_agent` with a contact address makes identification much faster. The
operator of the default Overpass server welcomes any project, but asks for that contact and for
notice before a large batch.

### Places: the town at `near`

A places search with `near` coordinates looks up the municipality at that point (Nominatim reverse
geocoding, no key; on by default, `[providers.reverse_geocode] enabled = false` or
`PIRGANO_REVERSE_GEOCODE=0` turns it off). The caller's query sometimes names a wrong or too broad
area: in "Festa Dei Bambini - Lavina Rezzo Genoa" Rezzo is in the province of Imperia, and the
engines answered with Genoa football pages. The town is used in two ways:

- **Entity match:** the town (its local name, and its name in the search language when it differs,
  e.g. Genova / Genoa) counts as a locality match, so a page naming it passes the locality check.
  Query words that spell the town count as locality rather than as the place's distinctive name.
- **Web engine queries only:** when the query does not name the town, the town is appended. When
  it names the town followed by one or two other words (a broader or conflicting area, like
  "Genoa" above), those words are dropped. Other providers get the query unchanged.

The lookup runs in parallel with the providers; only the web engines wait for it, at most
`engine_wait_ms` (250 ms). A cached town is ready at once; past the wait the engines search
without it, and the lookup goes on (up to `budget_ms`, 1500 ms) and is cached for the next search
near that point. It shares the `osm` provider's 1 request/s Nominatim limit, so under concurrent
searches lookups queue: on a cold cache most searches then go without the town. It sends
Pírgano's generic `[general] user_agent`, and every answer is cached by coordinates rounded to 3
decimals (~100 m) for `cache_ttl_secs` (30 days), so repeated places cost nothing.

A caller that already knows the town can send it with the search, and Nominatim is not asked:

```json
{"queries": ["Festa Dei Bambini Lavina"], "category": "places",
 "near": {"lat": 43.95, "lon": 7.88, "radius_km": 5}, "locality": "Rezzo"}
```

(`pirgano search ... --locality Rezzo` on the CLI.) Requests without `locality` behave as before.

### Probe it

`pirgano engines test` queries engines directly and works even when the add-on is disabled in
config. Enable flags are ignored (so Seznam can be probed while off).

```sh
pirgano engines test all "alhambra granada horarios"      # each engine once
pirgano engines test bing "rust async trait" --json        # one engine
pirgano engines test rotate "elecciones 2026"              # 6 pooled searches; shows who served each
pirgano engines test rotate "Setenil de las Bodegas" --category travel   # the travel pool (all engines)
```

`rotate` uses the pools from your config (default category `general`); the other forms probe the
named engines directly.

Blocks are reported with their reason (`rate_limited HTTP 429`, `blocked HTTP 403`, `blocked:
captcha/challenge page`) instead of silently returning empty results.

A flagged client can also get HTTP 200 with results unrelated to the query (Bing has answered
"best hiking trails in the Dolomites" with besthotels.es). Pírgano drops such a page as `poisoned`
when none of its top 5 hits shares a distinctive query word, and the search falls over to the next
engine; three poisoned pages in a row put the engine in cooldown like a block.

## Search latency and caching

Use `--time-budget-ms` or `time_budget_ms` in MCP and HTTP. Zero leaves the configured
policy unchanged. Positive values are clamped to 100–600,000 ms and can shorten the configured
deadline. With a caller budget, unfiltered searches outside Places may finish after a grace
period when enough URLs agree across multiple providers. In a long-running process, after 20
consecutive empty responses or timeouts for a provider, category and language, Pírgano shortens
the wait for that provider and checks again every tenth request. Explicit provider lists,
filtered requests and Places skip this adaptation.

Concurrent identical searches share provider work. Completed search responses are not stored
by default. A positive `[search] cache_ttl_secs` enables that cache, including in an existing
config. Fetched pages and reverse geocoding have independent caches.

Wikipedia combines text and nearby results in one request when given coordinates.
Its editions share a request budget within each running search engine. Wikidata
uses a separate budget for its Action API, including lookups by entity ID.
Each allows an initial burst of two requests and refills one slot every 600 ms.
Optional lookups use spare slots only. HTTP 429 or 503 pauses the affected API
according to `Retry-After` (1 second to 24 hours, default 30 seconds).
Geo-SPARQL remains independent. Starting another process creates fresh budgets.

### Category defaults

Places and general searches do not wait for their slowest provider. Defaults (`[search]`):

- **`max_latency_ms = 1000`:** the first pass returns by then. Providers still running are
  dropped and listed in `provider_stats` with status `late` (this does not count against the
  provider's circuit breaker). Providers made of several sources (heritage registries, Wikidata
  text search + Geo-SPARQL) hand over what they have just before the deadline.
- **`early_exit` + `grace_ms = 250`:** once the providers callers keep most have answered
  (`places`: `web_engines`, `wikidata`, `ourrs`, `osm`), the others get at most 250 ms more.
- **`rescue_ms = 800`:** the places second passes (Wikidata QID enrichment, and the prose
  rescue when no page matched) get at most 800 ms after the first pass.
- With search caching enabled, partial answers expire after at most 60 s.
- General search uses a 1,200 ms first pass. Early exit considers the routed
  members of `ourrs`, `wikipedia`, `web_engines`, `mwmbl`, `official_docs`,
  `releases` and `medlineplus`. A pending `ourrs`, `mwmbl`, `official_docs`
  or `releases` request can use up to 500 ms more.
- `budget_categories = ["places", "general"]`; other categories have no category deadline. Set
  `max_latency_ms = 0` to turn the budget off.

`wikivoyage` is no longer routed for `places` (city guides; 1 useful page in 240 place searches);
`travel` keeps it.

Use [bench-search](tools/bench-search/README.md) with `places-speed --sample PLACES.jsonl`.
It starts `pirgano serve` with a fresh cache, keyless mode and HTML engines
disabled. Add `--web-engines` to opt in to HTML search. It sends place searches from the sample and
reports wall time, latency percentiles, per-provider status counts and the good URLs
(`entity_match >= 0.6`) per place; `--compare` gives the overlap with an earlier run, `--rate`
fixes the request rate so paced providers see the same load in both runs. Historical measurements with HTML engines enabled on 150 places
(2026-12-10):

| Run (150 places) | p50 | p90 | max | places with a good URL | good URLs |
|---|---|---|---|---|---|
| 0.8 searches/s, before | 1202 ms | 2802 ms | 3840 ms | 146 | 1064 |
| 0.8 searches/s, after | 904 ms | 1445 ms | 1992 ms | 147 | 1063 |
| 20 concurrent, before | 2037 ms | 3454 ms | 5604 ms | 122 | 460 |
| 20 concurrent, after | 1508 ms | 2315 ms | 3036 ms | 116 | 436 |

At a fixed rate 82 % of the earlier good URLs come back and 194 new ones appear; two runs of
the old binary agree to the same 82 %, so the difference is run-to-run noise. At 20 concurrent
searches Bing (1/s) and OURRS (100/min) serve only a few searches either way.

## Tuning the ranking offline (record and replay)

Live comparisons of ranking changes are noisy: providers answer differently from run to run. Record
the raw provider lists once, then re-rank them offline under any config:

```bash
PIRGANO_RECORD_DIR=./rec pirgano serve
pirgano --config tuned.toml replay ./rec
pirgano --config tuned.toml replay ./rec --details
```

A record holds the query, each provider's ranked hits, observations and the
request fields used for ranking. Keep this directory private. Filenames use
a timestamp, process ID and counter. The records themselves contain source
URLs and excerpts in plain text. Searches scoped to the experimental people,
pages or discussions providers skip recording. Replay uses `ranked_at` for
freshness and falls back to the current time on older records. Add `--details`
for structured hit metadata. Tune `[search.rrf_k_by_category]` and
`[search.provider_weights.<category>]` against the same recorded inputs.

The [Rust evaluator](crates/pirgano-eval/README.md) compares two executables on
frozen rankings, MCP contracts, profiles, social extraction and loopback
workflows for research, maps, scraping and change tracking. Run
`cargo run --locked -p pirgano-eval -- check --bin ./target/release/pirgano`
on a built binary to reproduce the 54 common checks. Add `--social` for the
71-case suite on a build with `social-extract`. CI checks both builds against
the pinned reference. Optional local inputs add full captions,
archive searches, place mentions and media processing. With a labelled local
corpus, [score transcripts and OCR](crates/pirgano-eval/README.md#measure-local-speech-and-ocr)
and compare the recognized text and timing between builds.

The [0.2.3 evaluation notes](docs/EVALUATION_0.2.3.md) separate first-search
coverage, passage support, local extraction throughput and recognition error
rates. They cover the default executable and the optional social package.
[Recalculate the score tables offline](docs/evaluation/0.2.3/README.md)
with the standalone Rust verifier. It uses no credentials or third-party crates.

`cargo test` guards the general ranking: `crates/pirgano-providers/tests/ranking_regression.rs`
replays 30 recorded searches (`tests/fixtures/ranking/general.json`, built with
`pirgano-eval fixtures` from records plus LLM grades) and fails if mean DCG@10 drops
below its floor. It also checks the ordering of all 2,083 pairs with distinct
grades, including pages outside the top ten. The pairs share the same 30
queries. Use `pirgano-eval keyless OLD_RUN NEW_RUN` for paired live reports.
You can also [review matched excerpts without build labels](tools/bench-search/README.md#blind-review-of-two-saved-runs)
and [check documentation lookup](docs/BENCHMARK.md#check-documentation-lookup-offline)
on frozen publisher indexes.

## License

Pírgano uses the [MIT license](LICENSE). The standalone
[tinyasr-srt converter](extensions/tinyasr-srt/LICENSE) is GPL-3.0-or-later.
Its code, binaries and weights are excluded from Pírgano release packages.

## Structured scraping

Use `pirgano scrape URL --recipe recipe.toml`, full MCP `web_scrape` or HTTP `POST /v1/scrape` for direct HTML rows, pagination and PDF fields. See the [Canary Islands tender example](examples/canarias/README.md).

Use `pirgano scrape URL --auto` to discover a listing, then `pirgano watch URL --recipe recipe.toml --key id --changes-only` to compare snapshots. The [document guide](docs/DOCUMENTS.md) covers the standalone Rust executable, PDF evidence, optional OCR, Office, feeds, archives and JavaScript rendering.

Run the [native BOE benchmark](tools/bench-documents/README.md) for CLI and MCP checks or the [cross-engine benchmark](docs/BENCH_DOCUMENTS.md) for comparisons with Python, LangChain and Playwright.

## Independent profiles

Run `pirgano --profile pdf mcp` and `pirgano --profile web mcp` side by side with separate tools and caches. See [profiles](docs/PROFILES.md) and [two MCP entries](examples/profiles/mcp.json).

## Moving from Krill

Update your CLI scripts and MCP launch command from `krill` to `pirgano`, and rename
`KRILL_*` environment variables to `PIRGANO_*`. On Linux, the default configuration
directory is now `~/.config/pirgano/`. To reuse a previous configuration file, set
`PIRGANO_CONFIG="$HOME/.config/krill/config.toml"`. This selects the TOML file only.
Secrets and caches stay separate. Pírgano does not move your files.
If you registered the old MCP server, remove its `krill` entry before registering
`pirgano` in the same agent.
