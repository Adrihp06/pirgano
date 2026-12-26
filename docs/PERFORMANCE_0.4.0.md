# Pírgano 0.4.0 local performance and memory report

Date: 2026-12-26. Host: Linux x86_64, 16 logical CPUs, shared with other work
(load average about 7 during the run). All binaries are **release builds with the
default features and the same flags**. Comparisons are interleaved per repetition.
Numbers are reproducible with `scripts/bench_research.py` and the loopback fixtures
described below. No real search provider, LLM, GPU, NaN quota or Travel Ruter
service was contacted.

## Binaries and dependencies

| Binary | Version / commit | Bytes | MiB | SHA-256 prefix |
|---|---|---:|---:|---|
| Main before the change | 0.3.0, `f55c547` | 34,166,920 | 32.58 | `e4fe229d7e10` |
| 0.4.0 before this tuning pass | 0.4.0, `9a2beb5` | 35,065,032 | 33.44 | `f2bad74fb2db` |
| 0.4.0 candidate | 0.4.0, `5bd5626` | 35,237,960 | 33.61 | `c7ab6bbdaa7f` |

The candidate is **+1,071,040 bytes (+3.14 %)** over main: the guided research
engine, Pi/Cauce adapters, validation, reporting and examples. The tuning pass
between `9a2beb5` and `5bd5626` added 172,928 bytes (+0.49 %).

**Dependencies:** no third-party crate was added to `Cargo.lock` (zero new
package names; only the workspace crates moved to 0.4.0). The only new direct
dependency edge over main is `regex.workspace = true` in `pirgano-core` for
custom-schema `pattern` validation; `regex` was already in the workspace binary
through the extraction stack. The candidate removed the direct `hex` edge from
`pirgano-core` and the direct `regex` edge from `pirgano-retrieval` introduced by
the first 0.4.0 commit by using a small local hex encoder and citation parser.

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
    --prev "$HOME/.cache/pirgano-research/bin/pirgano-v040-pre" \
    --new "$HOME/.cache/pirgano-research/bin/pirgano-v040" \
    --out "$HOME/.cache/pirgano-research/bench.json" \
    --startup-reps 30 --search-reps 30 --extract-reps 20 \
    --extract8-reps 20 --research-reps 9 --reuse-reps 20 --memory-reps 5
```

The main binary was built from a clean detached worktree of `origin/main`
(`f55c547`), the pre-tuning binary from `9a2beb5`, and the candidate from
`5bd5626`, all with the command above. Cached `cmake`/`libclang` wheels already
present on the host were used; no package was downloaded.

## Results (median milliseconds unless stated)

| Operation | Main 0.3.0 | 0.4.0 pre-tuning | 0.4.0 candidate | Peak RSS (main → new) |
|---|---:|---:|---:|---:|
| Startup (`--version`) | 3.81 (mean 3.97) | 4.23 | 4.06 (mean 3.97) | 10.7 → 11.1 MiB |
| `search --provider simulated_search --json` | 82.50 (mean 85.89) | 81.77 | 82.91 (mean 93.08) | 22.9 → 23.1 MiB |
| `fetch` HTML document (about 80 KB) | 92.00 | 95.08 | 94.65 | 38.0 → 37.7 MiB |
| `fetch` 8 HTML documents in one call | 95.80 | 90.34 | 101.66 | 159.0 → **91.1 MiB** |
| `fetch` one PDF | 60.07 | 58.36 | 60.10 | 37.9 → 38.5 MiB |
| Guided research, cold (new only vs prev) | n/a | 86.02 (mean 88.22) | 91.61 (mean 87.73) | 43.3 → 42.4 MiB |
| Guided research, cached evidence, live server | n/a | 59.76 (mean 63.76) | **6.51** (mean 6.56) | 24.8 → **17.3 MiB** |
| Guided research, cached evidence, dead/offline config | n/a | 63.17 (mean 63.41) | **7.20** (mean 7.55) | 24.3 → **17.3 MiB** |

Absolute latencies moved with host load between runs (for example search medians
were about 50 ms in a lighter run and 82 ms here); the interleaved relative
comparison and request counts are the meaningful result.

### Request counts and reuse

| Run | Search requests | `robots.txt` | Page/PDF reads | Model requests |
|---|---:|---:|---:|---|
| Search | 1 | 0 | 0 | 0 |
| HTML/PDF extract | 0 | 0 (robots ignored in this flag set) | 1 (or 8 for eight URLs) | 0 |
| Research cold | 1 (origin-language query `Historia del Imperio Romano`) | 1 | 1 | 3 (extract 1, contradiction 1, synthesis 1) |
| Research reuse, live server, candidate | **0** | **0** | **0** | **0** |
| Research reuse, offline/dead config, candidate | **0** | **0** | **0** | **0** |
| Research reuse, live server, pre-tuning | 0 | 0 | 0 | 1 redundant contradiction call |

The pre-tuning binary re-ran the contradiction model whenever saved evidence had
an empty contradiction list; the candidate reuses the saved analysis and cached
synthesis directly. Cached evidence reuse is about **89 % faster** (59.8 ms →
6.5 ms) and removes the 1.8 MiB of extra process memory. With dead endpoints the
candidate still succeeds at 7.2 ms and contacts no network. Evidence generation
once with `--save-evidence` produced a 4,889-byte envelope with the same six
requests as the cold run.

## What changed and why

1. **Process-wide HTML reader cap.** Before, each fetcher could keep up to eight
   1 GiB HTML children, and multiple fetchers multiplied that. Now one global pool
   of at most four children is shared by every fetcher in the process (`html.rs`,
   `fetcher.rs`); the 20 s exchange timer includes waiting for a slot. In the
   8-page fixture, peak RSS fell **159.0 → 91.1 MiB (−42.7 %)** and children fell
   **9 → 5**, for **+5.9 ms (+6.1 %)** median latency. The address-space bound is
   5 GiB total (4 GiB HTML + 1 GiB PDF) instead of 9 GiB per fetcher. Single-page
   extraction is unchanged within noise. The cap is the reason `fetch.max_concurrency`
   remains 8 for work in flight while HTML parsing is globally bounded.
2. **No AI or engine initialization when unused.** The guided research model is
   never resolved by `mcp`, `search` or `fetch`; the legacy optional
   `[synthesizer]` still only initializes when explicitly enabled. Guided research
   resolves a model lazily only when extraction or fresh synthesis actually needs
   it; `--acquire-only`, offline cached reuse and cached synthesis work with no
   model configuration. Evidence
   reuse in the CLI does not build `ResearchEngine`, SQLite cache, providers,
   fetcher or HTTP model client. Cached reuse skips the redundant contradiction
   call when saved facts already carry an empty contradiction list.
3. **Deduplication and boundaries.** Official-targeted search is only added when
   the caller names an official domain (one query otherwise), redirect targets
   and identical page contents are deduplicated after fetch, and the extracted
   source text is prepared in place rather than copied three times. Evidence
   files are deserialized directly into the bundle and the loaded bundle is moved
   into the run instead of cloned. Extraction borrows sources while running
   bounded concurrent tasks and restores source order before assigning fact IDs.
4. **Timeouts, output caps and isolation.** Pi and Cauce calls keep the configured
   timeout; Pi stdout/stderr and Cauce response bodies are capped (8 MiB / 64 KiB
   and 4 MiB respectively), and Pi runs with `--offline` plus the existing
   no-tools/extensions/MCP/skills/context/session flags. Cached syntheses are
   re-validated before reuse.
5. **Cheaper data processing.** `pirgano-core` and `pirgano-retrieval` lost the
   extra direct `hex`/`regex` edges from the first 0.4.0 commit. A small local
   hex encoder replaced `hex`; a manual citation scanner replaced the per-call
   `Regex` compilation in synthesis validation (and parses `[F1, F2]` lists).
6. **Unix startup parity.** The 8 MB parser/runtime thread is now spawned only on
   Windows, where the 1 MB main-thread stack required it; Unix runs directly.
   Startup is back to main parity (median 4.06 vs 3.81 ms; mean 3.97 vs 3.97 ms)
   instead of paying a thread spawn on every command.

## Limitations

- Fixtures are synthetic local pages, the search plugin returns deterministic
  hits and the model is an immediate deterministic loopback response. These
  numbers compare Pírgano's own overhead, not real provider, network or LLM
  latency or answer quality.
- Timings share a loaded host (load average about 7) and vary by several ms;
  medians, means and the interleaved order are reported, but small differences
  such as search or cold research are within run-to-run noise.
- Peak RSS is a 0.2 ms sample of `VmRSS` across the process tree, not a kernel
  high-water mark; very short PDF/HTML child peaks can be missed (the PDF main
  and pre-tuning samples differ despite identical code paths). Address-space
  limits are separate caps and are not resident memory.
- The 8-page HTML comparison uses ~18 KB pages; larger pages stress the four-reader
  cap more and may trade more latency for the 4 GiB address-space bound. Lower
  `fetch.max_concurrency` if both latency and memory must stay lower.
- `main` 0.3.0 has no guided research command, so cold/reuse research is compared
  against the pre-tuning 0.4.0 binary built from `9a2beb5`.
- No Places evaluation, model GPU/NaN quota, pilot or service was used or changed.
  macOS and Windows reader memory limits still rely on the process/service limit,
  as documented in `docs/DOCUMENTS.md`.
