# krill

**krill** is a hyper-lightweight, single-binary, 100% open and legal AI-first federated web search, extraction, and reranking engine written in Rust.

Zero API keys. Zero search-engine scraping. Zero external containers.

## Why krill?

- **100% legal & open:** Federates orthogonal open sources (`OURRS / European Open Web Index 1.4B+ pages`, `OURRS Conversations`, `Wikidata P856`, `OSM Photon + OSM 0.6 tags`, `Wikipedia`, `Wikivoyage`, `Wikinews`, `Stack Exchange (SO + Travel)`, `MDN Web Docs`, `GitHub`, `Hacker News`, `OpenAlex`, `GDELT`, `RSS`, plus optional `Marginalia` with personal free key, and an opt-in web engines add-on (`DuckDuckGo`, `Bing`, `Mwmbl`, `Seznam`, `RightDAO`) fetched directly, disabled by default; see `[providers.web_engines]` in `config.example.toml`), typed open-licensed image search (`Openverse`, `Wikimedia Commons`, `NASA`), plus direct site mapping (`llms.txt`, `sitemap.xml`, optional Common Crawl CDX).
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

```bash
# Build default hyper-lightweight binary
cargo build --release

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

### MCP Server (Claude Code, Cursor, T3 Code, OpenCode)

```json
{
  "mcpServers": {
    "krill": {
      "command": "/path/to/krill",
      "args": ["mcp"]
    }
  }
}
```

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

An **optional** add-on that queries five secondary public search engines (DuckDuckGo HTML, Bing,
Mwmbl, Seznam, RightDAO) by fetching their public result pages directly from the `krill` binary.
No Docker, no SearXNG, no Google, no headless browser, no API keys. Results join the normal
provider fusion like any other provider.

- **Off by default.** Nothing is queried until you set `[providers.web_engines] enabled = true`
  (or `KRILL_ENABLE_WEB_ENGINES=1`).
- **Compiled behind the `web-engines` cargo feature** (on by default). To leave it out entirely:
  `cargo build --release --no-default-features`.
- **Caveat:** these engines' terms may not allow automated access, and they can block your IP.
  Keep the volume low and treat it as a personal-use tool.

### Enable it

```toml
[providers.web_engines]
enabled = true
mode = "rotate"                 # "rotate" (default): one pooled provider; or "all"
fanout = 1                      # rotate: engines asked per search where `fanouts` has no entry
max_attempts = 3                # rotate: real engine requests per search, incl. fallbacks (>= fanout)
cooldown_secs = 600             # cooldown after a block (429/403/202/captcha)
pacing_wait_ms = 0              # rotate: ms to wait for a free engine when the pool is paced (0 = skip)

[providers.web_engines.fanouts] # optional; engines asked per search, per category (0 = whole pool)
# travel = 0                    # default: every engine of the pool
# places = 0                    # default: every engine of the pool
# tech = 1                      # other categories default to `fanout`

[providers.web_engines.duckduckgo]
enabled = true
min_interval_ms = 4000          # minimum spacing between requests to this engine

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
  Each search asks the category's fanout of engines from the pool of its category (see below),
  in parallel, starting at a round-robin cursor per category, and skips engines in cooldown.
  - **`travel` and `places` ask every engine of the pool** (DuckDuckGo, Bing and RightDAO by
    default). Each engine's result list enters the RRF fusion as its own source
    (`web_engines:duckduckgo`, `web_engines:bing`, ...), so a page two engines agree on is
    boosted. In a tourism eval, DuckDuckGo + Bing together reached 90% travel quality against
    52% for one rotated engine; over ~950 real searches at 3 concurrent searches neither engine
    ever blocked us. An engine that is paced or cooling down is skipped and the others still
    answer: the provider only fails when no engine answered.
  - **Other categories rotate one engine per search** (`fanout = 1`), which keeps load per engine
    low. Set `[providers.web_engines.fanouts]` per category to change either (e.g. `places = 1`
    brings rotation back for places, `0` means the whole pool).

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
| `tech` | duckduckgo, mwmbl, bing, rightdao |
| `general` | duckduckgo, bing, rightdao, mwmbl (+ seznam if enabled) |
| `auto`, `news`, `academic` | duckduckgo, bing, rightdao, mwmbl |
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
Bing (`travel`/`places`: duckduckgo + rightdao; `tech`: duckduckgo + mwmbl + rightdao;
`general`/`auto`/`news`: duckduckgo + rightdao + mwmbl). Bing is routed when DuckDuckGo is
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
`budget_ms` (1500 ms; on timeout the search goes on without it). It shares the `osm` provider's
1 request/s Nominatim limit, sends Krill's generic `[general] user_agent`, and every answer is
cached by coordinates rounded to 3 decimals (~100 m) for `cache_ttl_secs` (30 days), so repeated
places cost nothing.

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

## License

MIT — see [LICENSE](LICENSE).
