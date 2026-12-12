# krill

**krill** is a hyper-lightweight, single-binary, 100% open and legal AI-first federated web search, extraction, and reranking engine written in Rust.

No paid APIs, no containers, no browser: one binary. One free key (OURRS, the European Open Web
Index) unlocks the main web source; everything else works without keys.

## Install

```bash
uvx krill-search --help        # run it without installing (uv); `krill-search` is the package name
pipx install krill-search      # or: uv tool install krill-search / pip install krill-search
npm install -g krill-search    # or run once with: npx krill-search
```

All three ship the same prebuilt binary (Linux x64/arm64, macOS Intel/Apple Silicon, Windows x64)
and install a `krill` command; nothing is compiled on your machine. Prebuilt archives are also on
the GitHub releases page. To build from source see [Quick Start](#quick-start).

## Connect it to your agent

```bash
krill setup                 # store the free OURRS key (and optional Bluesky app password)
krill install --detected    # register Krill in the agents found that lack web search (Pi, OpenCode...)
krill config                # what is on, what is off and how to enable it
```

- Krill shines where the agent has no web search of its own (Pi, OpenCode, Crush, Goose, local
  models, your own agents). `--detected` skips agents that already search the web (Claude Code,
  Codex, Gemini CLI, Cursor, Amp); `krill install <agent>` adds it anyway, `krill uninstall
  <agent>` removes it.
- `krill install` lists the supported agents; `krill install <agent>` does one, `--print` shows
  what it would change. Agents with an `mcp add` command get that command run; Gemini CLI, Cursor,
  VS Code Copilot, Warp and Junie get their JSON config edited (with a backup); the rest, and the
  frameworks (PydanticAI, LangChain, OpenAI Agents, Vercel AI SDK...), get the exact snippet.
- `krill install skill` writes an Agent Skill to `~/.agents/skills/krill/` for agents that use
  skills and shell commands.
- `krill mcp` is light by default: `web_search`, `web_fetch` and `krill_config`, about 470 tokens
  of the agent's context. `krill mcp --full` adds research, site maps and images (~11k tokens).
  `krill mcp --http 127.0.0.1:8080` serves the same over HTTP for clients that cannot start a
  process (n8n, Dify, Open WebUI).
- Every agent and framework, with its config and source: [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md).
- Every setting: `krill config example` (annotated) and `krill config defaults` (complete).

## Why krill?

- **100% legal & open:** Federates orthogonal open sources (`OURRS / European Open Web Index 1.4B+ pages`, `OURRS Conversations`, `Wikidata P856`, `OSM Photon + OSM 0.6 tags`, `Wikipedia`, `Wikivoyage`, `Wikinews`, `Stack Exchange (SO + Travel)`, `MDN Web Docs`, `GitHub`, `Hacker News`, `OpenAlex`, `GDELT`, `RSS`, `Mwmbl` (open non-profit index), plus optional `Marginalia` with personal free key, and an opt-in web engines add-on (`DuckDuckGo`, `Bing`, `Seznam`, `RightDAO`) fetched directly, disabled by default; see `[providers.web_engines]` in `config.example.toml`), typed open-licensed image search (`Openverse`, `Wikimedia Commons`, `NASA`), plus direct site mapping (`llms.txt`, `sitemap.xml`, optional Common Crawl CDX).
- **AI-first control:** Exposes `web_capabilities` (`/v1/capabilities`, `krill capabilities`) for live provider health & routing guidance, explicit `category` (`places`, `travel`, `tech`, `academic`, `news`, `general`, `auto`), `providers` / `exclude_providers`, multi-query fan-out, and structured `agent_hints` on every response.
- **Single Rust binary (~21 MB with `static-embed`):** Pure Rust TLS (`rustls`), embedded L1 (`moka`) + L2 (`SQLite` WAL) cache with `ETag`/`304` revalidation, pure-Rust PDF extraction, and query-focused `web_fetch`.
- **SOTA 2026 extraction & reranking:**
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

Building from source (the packages above already ship the binary):

```bash
# Build the default binary. The `impersonate` feature builds BoringSSL, so it needs cmake, a C
# compiler and libclang (without a system libclang: `. scripts/build-env.sh`, see the script).
cargo build --release

# Without the browser fingerprint for the web engines (no cmake/libclang needed)
cargo build --release --no-default-features --features web-engines

# Or include SOTA static multilingual embeddings (model2vec-rs)
cargo build --release --features static-embed

# Or include full stack (model2vec-rs + ONNX INT8 cross-encoder)
cargo build --release --features full
```

### CLI

```bash
# Inspect live provider health & AI-first strategies
krill capabilities

# Federated search (with explicit AI-first category)
krill search "Hola Coffee Madrid" --category places --json

# Clean Markdown / PDF extraction (with optional query-focused reranking)
krill fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --query "ownership model" --max-tokens 1500

# Full AI research pipeline (search + speculative fetch + rerank + token packing)
krill research "quantum error correction breakthroughs" --max-tokens 4000 --rerank balanced

# Open-licensed web image search (Openverse + Wikimedia Commons + NASA)
krill images "Kyoto temple autumn" --orientation landscape --commercial-only

# Map a domain via llms.txt & sitemap.xml
krill map docs.rs --limit 30
```

### MCP server

`krill install <agent>` registers it for you (see above). By hand, the entry is the same almost
everywhere: command `/path/to/krill`, args `["mcp"]`. Per-agent details: [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md).

### Self-Hosted HTTP + SSE + MCP Server

```bash
krill serve --bind 127.0.0.1:8080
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

## Add-on: web engines (opt-in)

An **optional** add-on that queries four secondary public search engines (DuckDuckGo HTML, Bing,
Seznam, RightDAO) by fetching their public result pages directly from the `krill` binary.
Mwmbl, an open non-profit index with a public JSON API, is not part of it: it is on by default as
its own `mwmbl` provider for general, tech and travel searches.
No Docker, no SearXNG, no Google, no headless browser, no API keys. Results join the normal
provider fusion like any other provider.

- **Off by default.** Nothing is queried until you turn it on with `krill config enable web-engines`
  (or `[providers.web_engines] enabled = true`, or `KRILL_ENABLE_WEB_ENGINES=1`); `krill config
  disable web-engines` turns it off again.
- **Compiled behind the `web-engines` cargo feature** (on by default). To leave it out entirely:
  `cargo build --release --no-default-features`.
- **Browser fingerprint.** With the `impersonate` feature (on by default) the scraped engines are
  reached with a real Chrome TLS and HTTP/2 fingerprint (`wreq`), so they see a normal browser
  rather than a library claiming to be one. Without it DuckDuckGo flagged Krill after ~45
  searches. Turn it off at runtime with `impersonate = false`. Mwmbl, an open API, always uses
  Krill's own User-Agent.
- **Caveat:** these engines' terms may not allow automated access, and they can block your IP.
  Keep the volume low and treat it as a personal-use tool.

### Enable it

```sh
krill config enable web-engines      # writes `enabled = true` to the config file
krill config enable seznam           # one engine of the add-on (seznam is off by default)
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
  Each search asks **one engine**: the first of its category's pool (places and travel:
  Bing, then DuckDuckGo, then RightDAO). The others are fallbacks, tried in pool order when the
  first is paced, cooling down, blocked or fails. On a 150-place bench (2026-12-10) DuckDuckGo
  and Bing supplied the same number of useful pages (39 each) and RightDAO none; at 40
  concurrent place searches Bing took ~160 requests at 1/s without a block, while DuckDuckGo and
  RightDAO answered 429. Bing therefore leads with a 1 s interval.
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
| `travel`, `places` | duckduckgo, bing, rightdao |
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
uses Bing freely. When the pooled provider asks DuckDuckGo and Bing together (travel and places),
their agreement is deliberate: in the tourism eval it was the strongest quality signal.

### Places: the town at `near`

A places search with `near` coordinates looks up the municipality at that point (Nominatim reverse
geocoding, no key; on by default, `[providers.reverse_geocode] enabled = false` or
`KRILL_REVERSE_GEOCODE=0` turns it off). The caller's query sometimes names a wrong or too broad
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
Krill's generic `[general] user_agent`, and every answer is cached by coordinates rounded to 3
decimals (~100 m) for `cache_ttl_secs` (30 days), so repeated places cost nothing.

A caller that already knows the town can send it with the search, and Nominatim is not asked:

```json
{"queries": ["Festa Dei Bambini Lavina"], "category": "places",
 "near": {"lat": 43.95, "lon": 7.88, "radius_km": 5}, "locality": "Rezzo"}
```

(`krill search ... --locality Rezzo` on the CLI.) Requests without `locality` behave as before.

### Probe it

`krill engines test` queries engines directly and works even when the add-on is disabled in
config. Enable flags are ignored (so Seznam can be probed while off).

```sh
krill engines test all "alhambra granada horarios"      # each engine once
krill engines test bing "rust async trait" --json        # one engine
krill engines test rotate "elecciones 2026"              # 6 pooled searches; shows who served each
krill engines test rotate "Setenil de las Bodegas" --category travel   # the travel pool (all engines)
```

`rotate` uses the pools from your config (default category `general`); the other forms probe the
named engines directly.

Blocks are reported with their reason (`rate_limited HTTP 429`, `blocked HTTP 403`, `blocked:
captcha/challenge page`) instead of silently returning empty results.

A flagged client can also get HTTP 200 with results unrelated to the query (Bing has answered
"best hiking trails in the Dolomites" with besthotels.es). Krill drops such a page as `poisoned`
when none of its top 5 hits shares a distinctive query word, and the search falls over to the next
engine; three poisoned pages in a row put the engine in cooldown like a block.

## Search latency budget (places, general)

Places and general searches do not wait for their slowest provider. Defaults (`[search]`):

- **`max_latency_ms = 1000`:** the first pass returns by then. Providers still running are
  dropped and listed in `provider_stats` with status `late` (this does not count against the
  provider's circuit breaker). Providers made of several sources (heritage registries, Wikidata
  text search + Geo-SPARQL) hand over what they have just before the deadline.
- **`early_exit` + `grace_ms = 250`:** once the providers callers keep most have answered
  (`places`: `web_engines`, `wikidata`, `ourrs`, `osm`), the others get at most 250 ms more.
- **`rescue_ms = 800`:** the places second passes (Wikidata QID enrichment, and the prose
  rescue when no page matched) get at most 800 ms after the first pass.
- An answer that misses late providers is cached for 60 s instead of `cache_ttl_secs`.
- **General:** `max_latency_ms_by_category = { general = 1200 }`, early exit on `ourrs`,
  `wikipedia`, `web_engines`. If ourrs is still running at 1.2 s, the search waits for it up to
  `extend_ms_by_category = { general = 500 }` more and returns as soon as it answers: on 60 live
  queries ourrs went from 10 late to 1 and DCG@10 from 4.60 to 4.75, worst case 1.7 s.
- `budget_categories = ["places", "general"]`; other categories wait for every provider. Set
  `max_latency_ms = 0` to turn the budget off.

`wikivoyage` is no longer routed for `places` (city guides; 1 useful page in 240 place searches);
`travel` keeps it.

Measure with `scripts/bench_places_speed.py` (stdlib Python): it starts `krill serve` with a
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
KRILL_RECORD_DIR=./rec krill serve            # every search writes ./rec/<ms>-<query>.json
krill --config tuned.toml replay ./rec        # same fusion + filters, prints the new top lists
```

A record holds each provider's ranked hits (rescue passes included) and the request fields the
ranking reads. `replay` runs the same fusion and post-filters as a live search, so with an unchanged
config it reproduces the live order exactly. Useful knobs: `[search.rrf_k_by_category]` and
`[search.provider_weights.<category>]`.

`cargo test` guards the general ranking: `crates/krill-providers/tests/ranking_regression.rs`
replays 30 recorded searches (`tests/fixtures/ranking/general.json`, built with
`scripts/make_ranking_fixtures.py` from records plus LLM grades) and fails if mean DCG@10 drops
below its floor. Raise the floor when a change improves it.

## License

MIT — see [LICENSE](LICENSE).
