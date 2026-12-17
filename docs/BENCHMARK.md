# Agent benchmark

How fast, and how well, does a search tool put useful evidence in front of an agent?
The [Rust harness](../tools/bench-search/README.md) runs Pírgano's light
MCP server without credentials. It can optionally compare
[free-search-mcp](https://github.com/sweetcornna/free-search-mcp) 1.0.1.
The default run only starts Pírgano. Both modes query public services.

See the [0.2.3 evaluation notes](EVALUATION_0.2.3.md) for controlled
comparisons, blind passage reviews and an external first-search test.

## Run it

```bash
cargo build --release --locked -p pirgano
cargo test --locked --manifest-path tools/bench-search/Cargo.toml
cargo build --release --locked --manifest-path tools/bench-search/Cargo.toml
bench=tools/bench-search/target/release/bench-search
"$bench" agents --bin target/release/pirgano --smoke
"$bench" agents --bin target/release/pirgano --interleave-langs --seed 290 --out /tmp/agent-run
"$bench" agents --report /tmp/agent-run
```

| Option | Meaning |
|---|---|
| `--engines pirgano,free-search` | the first one is the baseline of the paired comparison |
| `--limit 40` / `--lang es` / `--seed` | seeded sample (all languages of an intent stay together) / one language |
| `--out DIR --resume` | continue an interrupted run |
| `--report DIR` | score a finished run again, without network |
| `--top-k 8 --fetches 3 --fetch-tokens 3000` | the agent's budget |
| `--fixed-fetches` | keep reading distinct URLs after the first match up to the same budget |
| `--interleave-langs` | rotate the order of language variants across intents |
| `--pause 2 --timeout 60` | seconds between queries / per tool call |
| `--multilingual` | 10 shared intents in English, Spanish, Italian, French, German and Portuguese |
| `--web-engines` | enable optional web engines for this Pírgano process only |
| `--duckduckgo` | use DuckDuckGo as the sole HTML engine, with a default three-second pause and one attempt |
| `--record-providers` | retain local inputs to the ranker for offline analysis |

A run directory holds `meta.json` (versions, settings, query set hash), `rows.jsonl` (every result,
fetched text and error), `summary.json` and `summary.md`. The default is
`<temp dir>/bench-runs/<time>`; pass `--out` to keep it somewhere durable.

Each run uses a temporary home and empty provider caches. Pírgano runs with
`PIRGANO_KEYLESS=1`. The harness passes only selected environment variables to the servers.
It preserves the uv package cache for `uvx free-search-mcp@1.0.1`. Use `--free-search`
to supply a local executable. Run each configuration in a separate directory.

```bash
"$bench" agents --multilingual --fetches 1 --timeout 12 --pause 3 --out /tmp/pirgano-base
"$bench" agents --multilingual --fetches 1 --timeout 12 --pause 3 --web-engines --engines pirgano --out /tmp/pirgano-web
```

The second command opts into HTML engines. Omit it for a native, keyless
test. Set `--pause` to change the gap between queries. The optional
[DuckDuckGo configuration](../examples/duckduckgo-wait.toml) sets separate
provider pacing and limits each search to one attempt. Waiting reduces
bursts but cannot guarantee availability.

To isolate the effect of one provider on a fixed set of results, collect
once with `--duckduckgo --record-providers --fetches 0` and run
[`bench-replay RUN_DIR`](../tools/bench-search/README.md#replay-a-provider-comparison).
Keep the run directory private. The offline comparison uses the same
ranking implementation on both sides. A separate live run can produce
different provider responses, pacing or failures.

The multilingual suite in [`agents_languages.json`](../tools/bench-search/data/agents_languages.json) sends the original text
without a language hint. It is a small development set used while tuning language detection.
Each language has only ten examples. Use a held-out sample before generalizing.

## Queries

[`agents_queries.json`](../tools/bench-search/data/agents_queries.json) contains 100 intents, each in English and Spanish (200 queries): tech,
facts, science, health, legal, travel, product, news and release lookups. They are hand-written to
look like agent lookups. **They are not sampled from real user logs.** Each has an evidence rubric
(regex groups that hold the answer) and authoritative domains.

## The agent policy

The same for every engine, with no LLM:

1. `search(query, 8)`: the query and the count, nothing engine-specific.
2. If one result's title and snippet match every evidence group, stop.
3. Otherwise fetch results 1 to 3 in order until a page matches.

Pírgano: `web_search`, `web_fetch` (with the query, so long pages are focused). free-search: `search`,
and `web.fetch` through `exec`.
Engines run one after another on each query, in a shuffled order.

For a controlled diagnostic, collect a separate pair with `--fixed-fetches`.
This keeps the first recorded match and reads up to `--fetches` distinct
result URLs, including failed attempts. It makes no repeat requests to the
same result URL. The extra reads count towards total tool time and calls.
Use `recorded_candidates` for the primary comparison. The gap to
`any_candidate` consists of better saved alternatives and possible misses
where the agent did not record a match. Keep the collection policy identical
on both sides. The [paired evaluator](../crates/pirgano-eval/README.md#compare-live-keyless-searches)
validates the captured metadata and scorer and reports uncertainty grouped by intent.
It also breaks down the paired changes by subject and flags the subset with
a match on a fetched page from a domain listed in the dataset.
Current captures use the final page URL returned by Pírgano for domain checks
and preserve a different requested URL in the row. The `fetch_attribution`
field distinguishes these runs from older ones.

Use `bench-search inspect RUN_DIR 017-es --show-text` to review a match
offline. The [inspection guide](../tools/bench-search/README.md#inspect-an-individual-result)
explains how to verify the original byte offsets and digests. Omit
`--show-text` to keep source excerpts out of the report.

For four runs, reverse the collection order in the second pair. The
[repeated comparison](../crates/pirgano-eval/README.md#estimate-variation-between-live-runs)
shows which gains and losses repeat and which queries change when the
executable stays the same. Repetitions share the original intent groups.

## Metrics

| Column | Definition |
|---|---|
| solved | evidence found in a snippet or a fetched page (proxy) |
| snippets only | some result's title and snippet hold all the evidence |
| TTE p50/p90 | summed tool time until the first evidence, solved queries only |
| mean s, calls | all tool time and calls per query, solved or not |
| ~tokens | characters of the tool responses / 4; the tool list's own cost is reported apart |
| P@3 | top 3 results that match half the evidence groups or come from an authority domain |
| authority@3 | some top 3 result is from an authority domain |
| fresh@3 / dated@3 | news and releases only: top 3 with a date within 365 days / with any date |
| errors, empty | queries with a failed call / with no results |

`summary.md` splits every number by language and category, gives a 95% bootstrap interval for
solved (resampling intents) and a paired comparison with the baseline: queries only one side solved,
and the median time difference where both did.

### Compare the evidence

Read `evidence_audit.by_engine.pirgano.all` in `summary.json` alongside the
legacy `solved` rate. Audit v4 checks the cited excerpt or page with a bounded
text window, checks contextual clues such as units and separates question
snippets. It adds checks that related terms refer to the same event, date
or starting point. The checks reject number fragments such as a match for
`5 €` inside `2.5 €` and preserve line boundaries in clause checks.
The [paired evaluator](../crates/pirgano-eval/README.md) compares
two complete runs and reports changes by language, source type, listed domain
and fetch failures. Rerun `agents --report` with the same executable for both.
Neither score establishes that an answer is correct or current.

Use [`bench-search depth RUN`](../tools/bench-search/README.md#how-many-pages-were-worth-opening)
on a fixed-budget run to count coverage from snippets alone and after the
first, second and subsequent page attempts. Failed calls consume a slot and
empty searches stay in the denominator. The command replays stored text
without changing the original selection or contacting providers.

### Check a single call with pages included

For one `web_search` and no separate reads, collect with
`agents --inline-pages 2 --top-k 8 --fetch-tokens 4000`. Use a private
directory. `inline_pages.all` in the summary counts matches in previews,
focused bodies and their union. `bench-search inline-review RUN` checks the
first qualifying passage for every query and language. Follow the
[one-call protocol](../tools/bench-search/README.md#one-search-with-pages-included)
for the full command, budget checks and blind rating procedure.
See [results for the Linux package](EVALUATION_0.2.3.md#what-two-pages-add-in-one-search).

### Review the excerpts without revealing which build retrieved them

`bench-search review old new --seed 290 --show-text` draws a fixed sample
of one translation per intent from two completed runs. It shuffles the
selected contextual candidates and combines identical excerpts. Use the
[rating guide](../tools/bench-search/README.md#blind-review-of-two-saved-runs)
to score each excerpt against the displayed question. The result separates
complete support, partial support, unsupported excerpts, uncertainty and
questions for which the automated audit selected nothing. Keep the excerpts
private. Review complements the paired comparison and does not check the
truth of the statements.

For the first three titles and snippets, use
[`bench-search relevance old new`](../tools/bench-search/README.md#blind-relevance-of-the-first-three-results).
This separate masked review keeps every query and all three positions in the
denominator. It measures the share of relevant results, counts questions
with a fully supported answer in view, and compares the readers' decisions
with the historical P@3 proxy, without reading any pages.

## Limits

- **Solved is not correct.** A regex match can be a false positive (the number is there for another
  reason) or a false negative (another wording). Read a sample of `rows.jsonl` for both engines
  before quoting a difference. P@3 and authority come from the same hand-made rubric.
- **The stop rule is an oracle.** A real agent does not know when it has the answer, may rewrite the
  query, pick another result or call other tools. TTE is a lower bound for this fixed policy.
- **One tool path per engine.** free-search's `ask`, `scope`, `freshness` and `exec` pipelines,
  Pírgano's `category` and `--full` tools are not measured.
- **Token counts are estimates** (4 characters per token, lower accuracy for Spanish and code). The
  fetch budget is requested from each tool, and each applies it in its own way.
- **Freshness is what the text shows.** Dates are read from the URL, title, snippet and the engine's
  date field; an undated result is not necessarily old, and a date is not necessarily the publication.
- **The network decides a lot.** Keyless engines get rate-limited or blocked depending on IP and
  time of day. Check `errors` and `empty`, run more than once, and report date, place and versions.
  A long run can degrade the later queries; the shuffled order spreads that across engines.
- **Cold caches, warm server.** Server start is not timed. free-search may keep state outside its
  cache directory.
- **Rubrics age.** Current-fact rubrics (news, releases) were written in December 2026. Re-check
  them for a later run; the query set hash in `meta.json` tells runs apart.
- The query set and the harness were written in the Pírgano repository, by its side of the
  comparison. Treat that as a possible bias.

## Check documentation lookup offline

The [manual controls](../crates/pirgano-providers/src/providers/official_docs/catalogue_tests.rs)
pair 15 navigation queries with the expected document path and, where needed,
the exact section identifier. The routing test runs in the normal suite.
For the optional ranking test, prepare one directory containing local copies
of all 15 publisher indexes. Name each file after the first column of
`CASES`, without an extension. Each file should contain the unmodified UTF-8
body of the index identified by the corresponding
[publisher alias](../crates/pirgano-providers/src/providers/official_docs.rs).
Use only authorized copies and keep them private.

```sh
PIRGANO_TEST_MANUALS_DIR=/absolute/path/to/indexes \
  cargo test --locked --offline -p pirgano-providers --lib \
  official_docs::catalogue_tests -- --include-ignored --nocapture --test-threads=1
```

The test calls the provider's parser and ranker directly without making
network requests. Compare the printed SHA-256 digests before comparing ranks.
Both rank cutoffs include all 15 queries. The original snapshots lacked the
target entries for MariaDB and Redis. The check fails if any of the other
13 pages leaves the first three results. The test measures navigation within
one index. It does not check the final ranking across providers, the edition's
validity or the correctness of an answer.

## Place page discovery

Supply an external JSONL sample with one place per line. Include a unique
`qid`, a `name`, numeric `latitude` and `longitude`, and `category` for
`--typed`. Optional fields include `english_name` and the arrays `area`,
`official_area` and `all_names`. Use the same records in the same order
for both builds and fresh output filenames. The speed and quality commands
start an isolated keyless service. Both require an explicit `--web-engines`
to opt in to the HTML engine pool.

```bash
"$bench" places-quality --sample sample150.jsonl --bin /path/to/old/pirgano --web-engines --out old.jsonl
"$bench" places-quality --sample sample150.jsonl --bin target/release/pirgano --web-engines --typed --out new.jsonl
"$bench" places-quality --sample sample150.jsonl --engines free-search --out free.jsonl
"$bench" places-quality --sample sample150.jsonl --report --out new.jsonl
"$bench" places-quality --sample sample150.jsonl --report --audit --out new.jsonl
```

All engines receive the same place and area text and a limit of eight hits. Pírgano also
gets coordinates (5 km radius), category places and, with `--typed`, the sample's venue type.
The test compares workflows. Isolate the effect of the type by running the same binary
again without `--typed`. The default 1.55 s minimum start interval exercises pacing.
Check throttling and timeouts before interpreting the counts.

`name_at_3` counts places with the full name or a supplied alias in a top-three title or
snippet after removing punctuation, spacing, case differences and Latin accents.
`page_at_3` and `page_first` exclude OpenStreetMap, Wikimedia and Wikidata hosts.
These are discovery proxies. Homonyms, translations, abbreviations and generic names
require manual review. Neither a matching name nor a domain proves official status,
geographic identity, opening hours or content quality.

The [optional offline audit](../tools/bench-search/README.md#places-quality--place-discovery-quality)
also counts whole names, distinct locality mentions in the same result and
matches against supplied Wikidata identifiers or website hosts. Report
each against its own eligible sample size. It reuses the saved rows without
calling any provider.

For a paced run, pass `--batch --interval 0` to the Pírgano benchmark. Keep the same
sample, type hints, result count and web options for both runs. The client submits
one request at a time. Queue time counts towards call latency and the client timeout.
The server owns the spacing. The interactive baseline below uses a 1.55 s minimum
between starts. Compare both coverage and elapsed time.

```bash
"$bench" places-quality --sample sample150.jsonl --web-engines --typed --out interactive.jsonl
"$bench" places-quality --sample sample150.jsonl --web-engines --typed --batch --interval 0 --out batch.jsonl
```

Use recorded provider batches with `pirgano replay` to isolate ranking changes from
network variation. Replay includes each hit's `place` field, when present. Count
nearby contact records separately from raw occurrences. Verify examples for the same
business and town before treating a phone number or website as useful.
