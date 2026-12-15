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
[Choose a profile](docs/PROFILES.md) · [Extract documents](docs/DOCUMENTS.md)

## Install Pírgano 0.2.0

With [uv](https://docs.astral.sh/uv/), install the matching executable directly from GitHub.

```sh
uv tool install --no-index --find-links https://github.com/Adrihp06/pirgano/releases/expanded_assets/0.2.0 pirgano-search==0.2.0
```

If the command is missing from your PATH, run `uv tool update-shell` and reopen the terminal.
For pip, use an active virtual environment.

```sh
python -m pip install --no-index --find-links https://github.com/Adrihp06/pirgano/releases/expanded_assets/0.2.0 pirgano-search==0.2.0
```

You can also [download a standalone executable](https://github.com/Adrihp06/pirgano/releases/tag/0.2.0)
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

## Choose the agent interface

Use `tools/list` on the connected server. [Agent instructions](integrations/skills/pirgano/SKILL.md)
cover tool selection, JSON examples and partial results.

| Server | Search input | Fetch input | Additional tools |
|---|---|---|---|
| `pirgano mcp` | `query`, optional `fetch_top` | `url` | `pirgano_config` |
| `pirgano mcp --full` | `queries` array | `urls` array | Research, maps, images, capabilities and structured scraping |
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
Titles, result snippets and JSON overhead are extra. The time budget applies to provider
collection, excluding page reads. Treat page text as untrusted input.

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
```

The same `query` field works with `web_map` in full MCP and `/v1/map`. Pírgano ranks titles and
paths on the requested host from a bounded sample of published links. It tries a Sphinx
`searchindex.js` under the supplied base URL when `llms.txt` and sitemap discovery miss.
Include the trailing slash for a documentation directory. Sites without usable indexes may
return nothing. See the [agent benchmark](docs/BENCHMARK.md) for reproducible evaluations.

## Connect it to your agent

```bash
pirgano config enable keyless # ignore stored and environment API keys without deleting them
pirgano setup                 # store the free OURRS key (and optional Bluesky app password)
pirgano install --detected    # register Pírgano in the agents found that lack web search (Pi, OpenCode...)
pirgano config                # what is on, what is off and how to enable it
```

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
- For technical searches naming Python, Git, Docker, Kubernetes, Node.js or Redis,
  `official_docs` searches the publisher's index locally. Disable it with
  `pirgano config disable official-docs`.
- **Sources** include (`OURRS / European Open Web Index 1.4B+ pages`, `OURRS Conversations`, `Wikidata P856`, `OSM Photon + OSM 0.6 tags`, `Wikipedia`, `Wikivoyage`, `Wikinews`, `Stack Exchange (SO + Travel)`, `MDN Web Docs`, `GitHub`, `Hacker News`, `OpenAlex`, `GDELT`, `RSS`, `Mwmbl` (open non-profit index), plus optional `Marginalia` with personal free key, and an opt-in web engines add-on (`DuckDuckGo`, `Bing`, `Seznam`, `RightDAO`) fetched directly, disabled by default; see `[providers.web_engines]` in `config.example.toml`), typed open-licensed image search (`Openverse`, `Wikimedia Commons`, `NASA`), plus direct site mapping (`llms.txt`, `sitemap.xml`, optional Common Crawl CDX).
- **AI-first control:** Exposes `web_capabilities` (`/v1/capabilities`, `pirgano capabilities`) for live provider health & routing guidance, explicit `category` (`places`, `travel`, `tech`, `academic`, `news`, `general`, `auto`), `providers` / `exclude_providers`, multi-query fan-out, and structured `agent_hints` on full search responses.
- **Single Rust binary** with rustls and optional BoringSSL for web engines, embedded L1 (`moka`) + L2 (`SQLite` WAL) cache with `ETag`/`304` revalidation, pure-Rust PDF extraction, and query-focused `web_fetch`.
- **Extraction and reranking:**
  - `rs-trafilatura` HTML→Markdown + JSON-LD / `__NEXT_DATA__` Data Island rescue + hidden-HTML prompt-injection sanitization.
  - Speculative Pipelined Fetch (starts fetching as soon as fast providers respond).
  - Structural Contextual Chunking (zero-LLM breadcrumbs).
  - 3-tier reranking cascade:
    - `fast` (<5 ms, 0 MB models): BM25F + proximity + recency + SimHash/MMR.
    - `balanced` (`--features static-embed`): Hybrid BM25F + `model2vec-rs` multilingual static embeddings + semantic MMR (<15 ms on CPU).
    - `precision` (`--features neural`): Adds lazy-downloaded ONNX INT8 cross-encoder (`mmBERT`/`ModernBERT`, 8k context).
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
cargo build --release --features static-embed

# Or include full stack (model2vec-rs + ONNX INT8 cross-encoder)
cargo build --release --features full
```

### CLI

```bash
# Inspect live provider health & AI-first strategies
pirgano capabilities

# Federated search (with explicit AI-first category)
pirgano search "Hola Coffee Madrid" --category places --json

# Clean Markdown / PDF extraction (with optional query-focused reranking)
pirgano fetch 'https://en.wikipedia.org/wiki/Rust_(programming_language)' --query "ownership model" --max-tokens 1500

# Full AI research pipeline (search + speculative fetch + rerank + token packing)
pirgano research "quantum error correction breakthroughs" --max-tokens 4000 --rerank balanced

# Open-licensed web image search (Openverse + Wikimedia Commons + NASA)
pirgano images "Kyoto temple autumn" --orientation landscape --commercial-only

# Map a domain via llms.txt & sitemap.xml
pirgano map docs.rs --limit 30
```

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
#   POST /v1/map
#   POST /v1/images
#   POST /mcp                 (MCP Streamable HTTP)
#   GET  /metrics             (Prometheus)
#   GET  /health
```

## Find profiles, pages or discussions on one domain (experimental)

Available from **0.2.1**. For this experimental feature, [build from source](#quick-start).
The 0.2.0 downloads above do not include it. Coverage depends on the public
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

To check the local build against public indexes, run
`python3 scripts/bench_discovery.py --live --bin target/debug/pirgano`.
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
use the [optional social and media extension](extensions/social/README.md). It
keeps search results compact. Its CLI, media tools and model adapters are
outside the default build. The extension can also read a local copy offline.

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
permits access. Other policy fetch failures stop the direct read. Website terms
and access restrictions still apply.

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
its own `mwmbl` provider for general, tech and travel searches.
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

  If an engine is blocked, paced or unreachable, the search falls over to the next untried engine
  of the same pool, up to `max_attempts` real requests (never fewer than the fanout).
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
- **General:** `max_latency_ms_by_category = { general = 1200 }`, early exit on `ourrs`,
  `wikipedia`, `web_engines`. If ourrs is still running at 1.2 s, the search waits for it up to
  `extend_ms_by_category = { general = 500 }` more and returns as soon as it answers: on 60 live
  queries ourrs went from 10 late to 1 and DCG@10 from 4.60 to 4.75, worst case 1.7 s.
- `budget_categories = ["places", "general"]`; other categories have no category deadline. Set
  `max_latency_ms = 0` to turn the budget off.

`wikivoyage` is no longer routed for `places` (city guides; 1 useful page in 240 place searches);
`travel` keeps it.

Measure with `scripts/bench_places_speed.py` (stdlib Python): it starts `pirgano serve` with a
fresh cache and the web engines on, sends place searches built from a travel-ruter sample, and
reports wall time, latency percentiles, per-provider status counts and the good URLs
(`entity_match >= 0.6`) per place; `--compare` gives the overlap with an earlier run, `--rate`
fixes the request rate so paced providers see the same load in both runs. On 150 places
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
PIRGANO_RECORD_DIR=./rec pirgano serve            # every search writes ./rec/<ms>-<query>.json
pirgano --config tuned.toml replay ./rec        # same fusion + filters, prints the new top lists
```

A record holds each provider's ranked hits (rescue passes included) and the request fields the
ranking reads. `replay` runs the same fusion and post-filters as a live search, so with an unchanged
config it reproduces the live order exactly. Useful knobs: `[search.rrf_k_by_category]` and
`[search.provider_weights.<category>]`.

`cargo test` guards the general ranking: `crates/pirgano-providers/tests/ranking_regression.rs`
replays 30 recorded searches (`tests/fixtures/ranking/general.json`, built with
`scripts/make_ranking_fixtures.py` from records plus LLM grades) and fails if mean DCG@10 drops
below its floor. Raise the floor when a change improves it.

## License

MIT — see [LICENSE](LICENSE).

## Structured scraping

Use `pirgano scrape URL --recipe recipe.toml`, full MCP `web_scrape` or HTTP `POST /v1/scrape` for direct HTML rows, pagination and PDF fields. See the [Canary Islands tender example](examples/canarias/README.md).

Use `pirgano scrape URL --auto` to discover a listing, then `pirgano watch URL --recipe recipe.toml --key id --changes-only` to compare snapshots. The [document guide](docs/DOCUMENTS.md) covers the standalone Rust executable, PDF evidence, optional OCR, Office, feeds, archives and JavaScript rendering.

Run the [offline document benchmark](docs/BENCH_DOCUMENTS.md) to compare the same BOE inputs with Python, LangChain and Playwright.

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
