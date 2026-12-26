# Pírgano 0.4.0 local performance and memory report

Date: 2026-12-26. Host: Linux x86_64, 16 logical CPUs, shared with other work.
All binaries are **release builds with the default features and the same flags**.
Comparisons are interleaved per repetition. Numbers are reproducible with
`scripts/bench_research.py` and the loopback fixtures described below. No real search
provider, LLM, GPU, NaN quota or Travel Ruter service was contacted.

This version of the report measures the **review-hardened 0.4.0 branch** against
`origin/main` (`f55c547`, version 0.3.0). It replaces the earlier pre-review comparison
of intermediate tuning commits.

## Binaries and dependencies

| Binary | Version / source | Bytes | MiB | SHA-256 prefix |
|---|---|---:|---:|---|
| Main before the change | 0.3.0, `f55c547` | 34,166,920 | 32.58 | `98de124c5132` |
| 0.4.0 review-hardened candidate | 0.4.0, this branch | 35,374,888 | 33.74 | `b91ad65e7ab9` |

The candidate is **+1,207,968 bytes (+3.54 %)** over main: the guided research
engine, model adapters, structural verification, per-field schema support,
evidence persistence, shared limits, reporting and examples. No third-party crate
was added to `Cargo.lock`; existing workspace direct edges were reused (and the
unused `hex`/`regex` edges were removed by earlier 0.4.0 work).

## Method

- The benchmark server listens only on `127.0.0.1`. Its search side is an HTTP
  plugin provider explicitly named **`simulated_search`** (one `/search` request
  per search, deterministic hits). Its model side is an OpenAI-compatible local
  endpoint explicitly named **`simulated-cauce`** (`/v1/chat/completions`), which
  returns deterministic extraction facts, an empty contradiction list and a
  built-in-template synthesis for the fixture page. No real model or provider is
  used.
- The fixture page contains two verifiable sentences about the Roman Empire.
  The cold research run performs one search, one `robots.txt` lookup, one page
  read and three model exchanges: extraction, contradiction check and synthesis.
- Each invocation uses a fresh cache directory (`PIRGANO_CACHE_DIR`) and
  `PIRGANO_KEYLESS=1`. Latency is wall-clock time around the executable,
  including startup. Memory is the maximum sampled sum of `VmRSS` over the
  executable and its child processes (0.2 ms polling), plus sampled peak process
  count. `wait4` `ru_maxrss` is not used to avoid pre-exec parent contamination.
- Binaries are interleaved on every repetition. Sample counts: startup 30,
  search 30, HTML extract 20, 8-page HTML extract 20, PDF extract 20, research
  cold 9, evidence reuse 20, memory 5 runs per category. Full command:

```sh
CM_DIR=<cached cmake>/data/bin
CL_DIR=<cached libclang>/native
GCC_INC=$(gcc -print-file-name=include)
PATH="$CM_DIR:$PATH" LIBCLANG_PATH="$CL_DIR" \
  BINDGEN_EXTRA_CLANG_ARGS="-I$GCC_INC" \
  CARGO_TARGET_DIR="$HOME/.cache/pirgano-research/target-release" \
  cargo build --locked --release -p pirgano

TMPDIR="$HOME/.cache/pirgano-research/bench-tmp" \
  python3 scripts/bench_research.py \
    --main "$HOME/.cache/pirgano-research/bin/pirgano-main" \
    --new "$HOME/.cache/pirgano-research/bin/pirgano-v040" \
    --out "$HOME/.cache/pirgano-research/bench.json" \
    --startup-reps 30 --search-reps 30 --extract-reps 20 \
    --extract8-reps 20 --research-reps 9 --reuse-reps 20 --memory-reps 5
```

The main binary was built from a clean detached worktree of `origin/main`
(`f55c547`); the candidate was built from this branch with the same command.
Cached `cmake`/`libclang` wheels already present on the host were used; no package
was downloaded.

## Results (median milliseconds unless stated)

| Operation | Main 0.3.0 | 0.4.0 corrected | Peak RSS (main → new) |
|---|---:|---:|---:|
| Startup (`--version`) | 4.64 (mean 4.82) | 4.54 (mean 4.80) | 10.8 → 10.5 MiB |
| `search --provider simulated_search --json` | 56.64 (mean 59.79) | 52.19 (mean 55.32) | 24.1 → 23.3 MiB |
| `fetch` HTML document (about 80 KB) | 65.08 (mean 72.65) | 65.32 (mean 72.40) | 37.4 → 38.4 MiB |
| `fetch` 8 HTML documents in one call | 62.72 (mean 63.15) | 67.58 (mean 71.58) | 158.0 → **90.7 MiB** |
| `fetch` one PDF | 44.81 (mean 45.02) | 44.73 (mean 46.52) | 30.4 → 37.6 MiB |
| Guided research, cold (new only) | n/a | 74.18 (mean 75.28) | 47.7 MiB |
| Guided research, cached evidence, live server | n/a | 7.15 (mean 7.16) | 20.3 MiB |
| Guided research, cached evidence, dead/offline config | n/a | 7.85 (mean 7.82) | 20.1 MiB |

Absolute latencies moved with host load between runs; the interleaved comparison
and request counts are the meaningful result. The 8-page HTML change is the
process-wide reader cap: peak RSS fell **158.0 → 90.7 MiB (−42.6 %)** and sampled
children fell **9 → 5**, with a small measured latency increase (+4.9 ms median)
that is the tradeoff of serialising parser children and stays within run-to-run
variation for single-page extraction. Startup and single-page extraction remain at
main parity.

### Request counts and reuse

| Run | Search requests | `robots.txt` | Page/PDF reads | Model requests |
|---|---:|---:|---:|---:|
| Search | 1 | 0 | 0 | 0 |
| HTML/PDF extract | 0 | 0 (robots ignored in this flag set) | 1 (or 8 for eight URLs) | 0 |
| Research cold | 1 (origin-language query `Historia del Imperio Romano`) | 1 | 1 | 3 (extract 1, contradiction 1, synthesis 1) |
| Research reuse, live server | **0** | **0** | **0** | **0** |
| Research reuse, offline/dead config | **0** | **0** | **0** | **0** |

Cached evidence reuse needs no network, model or search engine and measures about
7–8 ms including process startup. Evidence generation once with `--save-evidence`
produced a 5,053-byte envelope with the same six fixture requests as the cold run
(the envelope is written atomically as acquisition/analysis stages complete, so a
later synthesis/provider failure keeps the acquired evidence).

## What changed and why

1. **Guided research verification and custom schemas.** Complete numeric tokens
   (grouping and decimal variants), unit/context checks, incompatible dates and
   multilingual negation cues are checked structurally; documentation states this is
   not a semantic-entailment guarantee. Custom schemas accept a `{data, support}`
   response with JSON-Pointer support for every non-null leaf, including nested
   numbers and booleans, record `validation.field_support`, and reject invented
   values absent from supporting facts (for example a price of `42` or weight
   `9.9`). Direct cited/inferable documents remain compatible.
2. **Official domains and evidence reuse.** Official classification uses exact
   configured hosts or real subdomains of trusted institutional/brand/reference
   suffixes; prefix/partial attacks (`sony.evil.test`, `a.gov.evil.com`,
   `notwikipedia.org`) are not official. Changing only output language or a
   compatible template reuses stored facts and contradictions without extraction or
   contradiction calls. `--save-evidence` uses a temporary file and atomic rename
   at each stage, preserving existing valid files on early failures.
3. **Process-wide limits and server surfaces.** Research runs, model calls and
   Pi/exec child processes share process-wide limits (`max_concurrent_runs`,
   `max_concurrent_models`, `max_concurrent_processes`) across HTTP/MCP/CLI
   surfaces. HTTP/MCP reject request-level `engine`/`model` overrides and use server
   `[research]` configuration; HTTP returns 400/429/500 and MCP distinguishes
   `invalid_params` (-32602), saturation (-32001) and internal errors (-32603).
4. **Process-wide HTML reader cap.** One global pool of at most four HTML reader
   children is shared by every fetcher in the process; the 20 s exchange timer
   includes waiting for a slot. This is the source of the 8-page memory reduction
   above while keeping single-page extraction at parity.
5. **Lazy model/engine initialization and deduplication.** Search, fetch, scrape,
   MCP and acquire-only runs never initialize a model; CLI evidence reuse does not
   build `ResearchEngine`, SQLite cache, providers, fetcher or HTTP model client.
   Cached syntheses are revalidated and need no model. Redirect/content duplicate
   reads are deduplicated and saved evidence is moved into the run rather than
   cloned.
6. **Bounded output and cheaper data processing.** Pi stdout/stderr and Cauce
   response bodies are capped and Pi runs isolated with `--offline` and no tools,
   extensions, MCP, skills, context files or sessions. Small local hex/citation
   handling removed extra direct dependencies; the parser/runtime thread is spawned
   only on Windows so Unix startup stays at main parity.

## Limitations

- Fixtures are synthetic local pages, the search plugin returns deterministic
  hits and the model is an immediate deterministic loopback response. These
  numbers compare Pírgano's own overhead, not real provider, network or LLM
  latency or answer quality.
- Timings share a loaded host and vary by several ms; medians, means and the
  interleaved order are reported, but small differences such as startup, search or
  cold research are within run-to-run noise.
- Peak RSS is a 0.2 ms sample of `VmRSS` across the process tree, not a kernel
  high-water mark; very short PDF/HTML child peaks can be missed (the PDF main and
  candidate samples differ despite identical code paths). Address-space limits are
  separate caps and are not resident memory.
- The 8-page HTML comparison uses ~18 KB pages; larger pages stress the four-reader
  cap more and may trade more latency for the 4 GiB address-space bound. Lower
  `fetch.max_concurrency` if both latency and memory must stay lower.
- `main` 0.3.0 has no guided research command, so cold/reuse research is reported
  for the 0.4.0 candidate only.
- Numeric/unit/date/negation and field-support verification are structural checks;
  they cannot prove semantic entailment. Review generated reports before publishing.
- No Places evaluation, model GPU/NaN quota, pilot or service was used or changed.
  macOS and Windows reader memory limits still rely on the process/service limit,
  as documented in `docs/DOCUMENTS.md`.
- Follow-up (polarity and per-field backing checks): lexical string work over the
  cited facts only, no model call, request or dependency. The unit suite validating
  these cases runs in about 20 ms in a debug build; the release benchmarks above were
  not repeated, and the check does not touch startup, search, extract or memory paths.
