# krill

**krill** is a hyper-lightweight, single-binary, 100% open and legal AI-first federated web search, extraction, and reranking engine written in Rust.

Zero API keys. Zero search-engine scraping. Zero external containers.

## Why krill?

- **100% legal & zero API keys:** Federates 6 orthogonal open sources (`MOSAIC / OpenWebSearch.eu`, `Marginalia`, `Wikipedia`, `GDELT + RSS`, `OpenAlex`, `Hacker News`) plus direct site mapping (`llms.txt`, `sitemap.xml`, optional Common Crawl CDX).
- **Single Rust binary (~12–18 MB):** Pure Rust TLS (`rustls`), embedded L1 (`moka`) + L2 (`SQLite` WAL) cache with `ETag`/`304` revalidation.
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
# Federated search
krill search "open web index europe" --json

# Clean Markdown extraction
krill fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --max-tokens 1500

# Full AI research pipeline (search + speculative fetch + rerank + token packing)
krill research "quantum error correction breakthroughs" --max-tokens 4000 --rerank fast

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
#   POST /v1/search
#   POST /v1/fetch
#   POST /v1/research
#   POST /v1/research/stream  (SSE)
#   POST /v1/map
#   POST /mcp                 (MCP Streamable HTTP)
#   GET  /metrics             (Prometheus)
#   GET  /health
```

## License

MIT — see [LICENSE](LICENSE).
