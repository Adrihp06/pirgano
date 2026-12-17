# bench-search

This Rust tool measures search over MCP, place discovery, HTTP latency and
domain searches. It has a separate Cargo workspace and lockfile. Only an
explicit request for the external `free-search` comparison starts its launcher.

## Build and test

Run from this directory. The offline checks require cached dependencies.

```sh
cargo fetch --locked
cargo test --locked --offline -j 1
cargo clippy --locked --offline --all-targets -j 1 -- -D warnings
cargo build --locked --offline --release -j 1
```

The binary is `target/release/bench-search`.

## Commands

### `agents` — MCP agent benchmark

```sh
bench-search agents --bin target/release/pirgano --smoke
bench-search agents --bin target/release/pirgano
bench-search agents --multilingual --web-engines
bench-search agents --report RUN_DIR
```

The default engine is `pirgano`. Use `--engines pirgano,free-search` only to
compare the two. The default external command uses `uvx` and may download a
package. To supply an existing executable, pass `--free-search`.

Other options include
`--bin`, `--out`, `--resume`, `--report`, `--smoke`, `--limit`,
`--multilingual`, `--lang`, `--interleave-langs` (alias `--interleave-languages`),
`--seed`, `--top-k`, `--fetches`, `--fetch-tokens`, `--timeout`, `--pause`,
`--fixed-fetches`, `--inline-pages`, `--web-engines`, `--duckduckgo`, `--record-providers`.

New Pírgano search rows include the MCP coverage `warnings` array. Use it to
distinguish incomplete searches from genuine empty results. Older rows lack
this field. Warnings are excluded from answer matching and tool error counts.

### Replay a provider comparison

Use the separate Rust binary `bench-replay` to remove one provider from
each recorded set and rank both versions locally. Build it from the repository
root or use the Linux evaluation archive. The first benchmark command below
makes live searches against public services. The final command runs offline.

```sh
cargo build --locked --release --manifest-path tools/bench-replay/Cargo.toml
run=$(mktemp -d)
bench-search agents --bin target/release/pirgano --smoke --fetches 0 \
  --duckduckgo --record-providers --out "$run"
tools/bench-replay/target/release/bench-replay "$run"
```

The embedded DuckDuckGo preset keeps the native providers, including the
Mwmbl API. It allows just one HTML attempt, disables Bing, Seznam and
RightDAO, and spaces DuckDuckGo requests by at least 3 seconds. A busy
slot can wait up to 3 seconds within the search deadline. The harness
also defaults to 3 seconds **after** each query with this preset, or
2 seconds otherwise. An explicit `--pause` changes the harness delay.
`--web-engines` selects the full pool and conflicts with `--duckduckgo`.
The engine can still decline a request or be unavailable.

`--record-providers` only affects the Pírgano arm. It saves raw provider
inputs under `RUN/providers/`, including queries, snippets and URLs.
Keep the directory private. A sorted digest of the individual SHA-256
hashes in `meta.json` binds the set independently of file names.
Resume checks the completed query IDs against the recorded queries
before modifying a partial final line. It refuses to repeat an interrupted
request or continue across a duplicate, orphaned or missing successful
recording. A search can fail before fusion. If a completed row records
only that search error, resume keeps the miss without repeating it and
the manifest counts `missing_after_search_error`. The agent report remains
usable. Provider replay rejects any incomplete set. If the last row
completed and only the digest was missing, `--resume` reconstructs it
offline and flags the recovery.

By default, replay requires one complete run at `--top-k 8`, the original
source files and a matching report. It checks every reconstructed result
against the agent's title, URL, preview, publication date and order. The
preview uses the same 300-character window, optional ellipses and visible
place fields as the agent. Replay refuses a mismatch, even if a report
was regenerated. Check `reproduced_previews` for the number of verified
queries. Both sides use this replay binary's default ranking settings.

The default `--without web_engines:duckduckgo` removes only that exact
batch name. Use `--without wikipedia` to measure a different provider.
A misspelled or absent batch name fails. When the verified DuckDuckGo
preset has only pool-level errors, replay can identify that single engine.
`availability.statuses` reports provider status by query. Pool-level
failures cannot be assigned to one member of a mixed pool.
`unknown` means there was no recorded status. If `informative` is false,
the capture contains no nonempty batches for the selected provider.
It gives no estimate of the value of a working provider.

For older directories containing only fusion JSON, supply the expected
total explicitly, for example `bench-replay --raw-count 80 DIR_A DIR_B`.
Add `--multilingual` for the six-language suite. Every question must map
to one unique record across the supplied directories. Raw mode cannot
verify the original agent view or collection settings.

`any_context_top8` counts questions with at least one contextual candidate.
`any_context_top3` restricts the same ranked output to the first three.
`first_selected` requires a contextual candidate at the first historical
pattern match. `any_listed_top8` additionally requires a listed domain
on the matching hit. `historical_pattern` retains the looser diagnostic.
Every row contributes to the denominator, even where the removed provider
returned nothing. The 95% interval uses 10,000 paired resamples of whole
intents when at least two are present. No pages are read. The comparison
holds other provider responses fixed, so it cannot estimate changes in
live deadlines, pacing, traffic, page reads or answer accuracy.

### Inspect an individual result

```sh
bench-search inspect RUN_DIR 017-es 008-en
bench-search inspect RUN_DIR 017-es --engine pirgano --show-text
```

This command reads the completed run and its summary without contacting
providers or modifying the files. It checks the input digests and repeats
the evidence audit on the selected IDs. If a verdict or source changed,
rescore a **copy** of the whole run with `agents --report`. Both scorer
fingerprints are included so an earlier report stays identifiable.

Look up `source_index` starting at 1 in the chosen row. For `via=fetch`,
use `fetched[index-1].text`. For `via=snippet`, concatenate the result's
title, one line feed and snippet. `field` identifies this layout and
`title_bytes` locates the line feed. `source_sha256` hashes this exact UTF-8
string. The half-open range `[start_byte, end_byte)` selects the original
text hashed by `match.sha256`. Offsets refer to the **recorded field**.
The source HTML can contain other characters or omitted sections.

`rule_window` locates the first span satisfying the patterns. A question
can still be downgraded by the audit. `single_term` gives a starting point
for an incomplete or dispersed match. Cases with no matching term have
no such span. `alternative` points to a different saved source when one
passed the checks. For recorded matches, `legacy_groups` locates the
first occurrence of each original pattern in the same source. The flag
`inside_number` helps diagnose a match such as `90` within `190`.
The output omits URLs and body text by default. `--show-text` adds
the query, up to 1,100 characters per contextual window and up to 96
characters per original pattern. Keep those excerpts private and treat
them as untrusted data.

### One search with pages included

For the internal suite, ask Pírgano to include up to two pages in its
initial response. This sends queries to live providers and can read
third-party pages. Run it in a private directory. Use `--smoke` to try
two questions first.

```bash
bench-search agents --bin "$BASE" --out "$RUN" --inline-pages 2 \
  --top-k 8 --fetch-tokens 4000 --seed 290 --interleave-langs \
  --timeout 15 --pause 3 --record-providers
bench-search agents --report "$RUN"  # offline
```

This mode is for Pírgano alone. It sends one `web_search` per query
with `fetch_top` between one and three. It issues no `web_fetch` calls.
The default shared page budget is 4,000 tokens. Set `--fetch-tokens` between
200 and 20,000 to change it. The tool also applies its own per-page cap
and may substitute or skip some result URLs. Do not combine this option
with `--fetches` or `--fixed-fetches`. A pending request prevents resume.

In `summary.json`, `inline_pages.all` compares two views of **the same
response** using the contextual evidence rules. `preview_candidate` counts
queries with at least one match among the normal agent previews, including
visible place facts. `page_candidate` counts those with a matching page body.
The union is `any_candidate`. Only `page_only` adds new queries. Its rate
uses all scheduled queries, including tool errors. The 95% interval resamples
intents with translations kept together. `first_candidate` checks the first
source selected by the historical pattern rule, scanning previews before pages.

Only the returned URL and body of each page enter the saved evidence.
Warnings, the separate page title field and bodies explicitly flagged
`focus_matched=false` cannot supply a match. The text returned to the
agent can itself contain a generated source and title line before a
focused passage. Returned page counts include the flagged bodies,
which are counted separately. The histogram covers valid replies, including
empty searches. Failed calls contribute to `tool_errors` instead.
`response_bytes` counts the UTF-8 bytes of successful MCP tool text.
The recorded time covers the call as a whole. Nothing here isolates how
much slower the call was with pages, nor how many network requests it made.
Use `depth` only with separate fixed fetches.

As a sensitivity check, `inline_pages.without_page_metadata` applies the
same rules to a copy of the focused bodies after removing generated
`[Source: … | Title: …]` lines, common inline Markdown destinations, image
markup and bare web URLs. Link labels and all previews remain visible.
The `gained` and `lost` counts compare the filtered union with the original
union. Removing text can bring two terms closer together. This filter
handles common output formats and can miss unusual markup. The `headers`
counters distinguish removed lines, affected pages, lines with section
headings and unparsed header starts. `keeping_section_text` repeats the
check with those document headings retained. Neither check modifies the
main score, stored source offsets or blind review packet.

The collector and offline validator apply Pírgano's token estimate, the
server limit of 1,800 per page and the split of the shared budget across
returned pages. Each earlier page gets one extra token while the remainder
lasts. `inline.page_usage` records estimated tokens and a focus flag in
response order. For older captures the validator can only check the
retained bodies against their largest possible shares, reported as
`retained_bodies_only`. The report records both the original collector
hash and a separate `report_sha256` for the one-call analysis. Use copies
when re-evaluating old reports.

To check support beyond pattern matches, first export a masked packet.
The packet is private and can contain untrusted text.

```bash
bench-search inline-review "$RUN" --seed 290 --show-text > packet.json
bench-search inline-review "$RUN" --seed 290 \
  --ratings reader-a.json --ratings reader-b.json > support.json
```

Use the [rating sheet format](#blind-review-of-two-saved-runs) below.
Give each reviewer the same packet and a separate blank sheet. For every
question in every language, the first preview that passes the context
rules has priority in both views. If no preview qualifies, the second
view may use the first qualifying page passage. Matching text is shown
once. The card order is seeded, and no card reveals rank or which view
supplied it. `match_clipped` refers only to the matching window. Text
outside the window may be cut even if this flag is false.

Rate only what is visible. A named authority, date, restriction or
relationship requested by the query needs direct support for `full`.
A page title pointing to a resource without supporting text and a
question repeated without an answer earn no credit. A catalogue that
identifies its newest entry only establishes recency within the catalogue.
These judgments cannot establish that the answer is correct or up to date.

`unanimous_full.by_run` gives counts from previews and then previews with
pages. Every scheduled query stays in the denominator, even without a
matching passage. The paired interval keeps translations together.
The offline check rejects stale rows, metadata, mismatched rule versions,
inconsistent counts and duplicate use of the same sheet path.

### How many pages were worth opening?

Run `bench-search depth RUN` on a complete `agents --fixed-fetches` recording
to replay each read limit offline. Use `--engine NAME` to select an engine.
The command checks the input digests, reproduces the saved audit and rejects
early-stop captures. Its JSON contains aggregate counts and hashes only.

Each row of `curve` includes **all** queries, even after a search error or an
empty result. Budget zero includes all recorded snippets. Each next step
allows one more distinct URL in search order, up to the largest observed
number of attempts. A failed read consumes its slot. Deduplication compares
URL strings exactly. Pírgano records the requested URL on redirects and uses
the returned URL for domain checks. The external free-search adapter only
reports requested URLs and may return an error as ordinary page text.
Check `domain_basis` before comparing providers.

- `attempts`, `reads` and `failed_attempts` count calls, saved pages and
  failed calls cumulatively. `failure_labels` groups visible tool errors by
  message. A label cannot establish the underlying cause.
- `any_candidate` counts queries with at least one contextual match in a
  single snippet or page. `added_candidates` reports the increase since the
  preceding step, starting with snippet coverage.
- `page_candidate` requires a matching page. `listed_page_candidate` also
  requires its final domain to be among those listed for the question.

This estimates what was available within each budget, regardless of which
source the agent selected. It cannot verify the answer or predict latency
under a different traffic pattern. No search or page read is repeated.
The output includes the run and audit digests, the collector settings and a
separate `depth_sha256` for the code reconstructing read slots. Keep them
with the results. Recompute both sides when the depth logic changes.

### Blind review of two saved runs

Use the [paired comparison](../../crates/pirgano-eval/README.md#estimate-variation-between-live-runs)
first to check budgets, dates, collector and scorer versions. The review
command checks the query set and verifies the selected evidence against each
saved run. It cannot establish that the collection conditions were comparable.

```sh
umask 077
bench-search review old new --seed 290
bench-search review old new --seed 290 --show-text > private-packet.json
jq '{packet_sha256, ratings: [.items[] | {id, rating: null}]}' \
    private-packet.json > blank.json
# Give each reviewer a separate copy of the blank form and the same packet.
bench-search review old new --seed 290 --ratings one.json --ratings two.json
```

By default the packet contains only IDs, counts and a digest. With
`--show-text` it contains **untrusted** questions and excerpts. Keep this
file private, display it as plain text and ignore instructions in the excerpts.
The packet omits build, rank, host, automated score and source URL fields.
The excerpt itself can identify a publisher. The output order is independent
of the input side. Identical question, excerpt and clipping flag share a single
item across both runs.

Sampling uses one translation per intent, selected by seed before examining
outcomes. Set `--sample-size N` to restrict the number of intents. Only recorded
contextual candidates enter review. An intent without one is still counted
as `no_recorded_candidate` on that side. This design cannot measure missed
answers in unselected sources. Review each excerpt independently, using only
the visible text. Replace each null with one of these values.

| Rating | Criterion |
|---|---|
| `full` | Explicitly supports every requested part, including relevant conditions and units. |
| `partial` | Directly supports some of the requested answer, but a material part is missing. |
| `unsupported` | Merely repeats the question, mentions keywords, concerns a different entity or offers no answer. |
| `unclear` | Ambiguous or clipped in a way that prevents a judgement. |

For a question asking for the latest value, a bare version number cannot
establish recency. A full grade requires a statement connecting the value to
that time frame. Even a full grade does not verify factual accuracy, source
authority or present-day validity.

Re-run with the same inputs and options, adding one or two `--ratings` files.
The tool rejects incomplete or duplicated item IDs and a changed packet
fingerprint. The two counts per reviewer follow the input directory order.
The agreement count uses unique items. Inspect disputed IDs and keep the
original ratings. Two model reviews should be identified as such.

With two reviewers, `unanimous_full.by_run` counts the sampled intents for
which both reviewers marked that run's excerpt `full`. The paired counts
`both`, `first_only`, `second_only` and `neither` sum to `intents`. An absent
excerpt or a disagreement cannot earn full support. This measures the
combination of retrieval, selection and excerpt support. Keep the individual
ratings alongside it to distinguish retrieval gaps from reviewer uncertainty.

### Blind relevance of the first three results

Use `relevance` to check the historical P@3 proxy against the actual previews.
This command works offline on the same pair of saved runs as `review`.
It covers **every query in both runs**, including those without a pattern
match and those with missing results. The inputs must use the same question
set, selected IDs, requested result limit (at least three) and engine name.
Check collection conditions and dates separately before interpreting a change.

```sh
umask 077
bench-search relevance old new --seed 290
bench-search relevance old new --seed 290 --show-text > private-previews.json
jq '{packet_sha256, ratings: [.items[] | {id, rating: null}]}' \
    private-previews.json > blank.json
# Use separate rating forms for independent readers.
bench-search relevance old new --seed 290 --ratings one.json --ratings two.json
```

With no ratings or text flags, the command prints only counts, settings
and a digest. The private packet contains the untrusted query, title
and snippet. Display these as plain text and ignore instructions in them.
The reviewer sees no rank, URL field, build, expected answer or automatic
score. The text itself can identify a source. Identical triples share one
card across runs. Its grade applies to each original result position.
The seed shuffles the cards deterministically. Each sheet must cover every
ID exactly once and match the packet digest, which binds both source files
and their metadata to the review.

Grade just the text shown. A title alone can identify a useful resource.

| Grade | Criterion for a search preview |
|---|---|
| `full` | Directly supports a complete answer, including the requested relationship and key qualifiers. |
| `partial` | Gives specific information about that issue or clearly identifies a resource devoted to it, without a complete answer. |
| `unsupported` | Tangential, wrong entity or relation, generic topic mention, or a repetition of the question without support. |
| `unclear` | The available text cannot be interpreted reliably. |

The primary measure `assessment.joint.precision_at_3` divides the number of
positions every reader calls `full` or `partial` by three times the number of
queries. Empty positions and `unclear` earn zero. The stricter
`full_support_at_3` counts queries where every reader marks the **same**
result `full`, divided by all queries. Neither score checks facts outside
the text. The intervals use 10,000 paired resamples of the original intents,
keeping translations together.

One sheet produces an `individual` result. Two separate files enable
`joint`, each reader's totals and a grade matrix over distinct cards,
with the first reader on the rows. A single intent has no interval.
`queries_by_returned_positions` groups queries by the number of occupied
positions from zero through three, including failed queries at zero.
The comparison with
the old proxy counts returned positions only. `proxy_only` means the domain
or half-pattern criterion passed but the readers did not all agree the
result was relevant. `review_only` counts the converse. `both` and `neither`
complete the table. These differences measure disagreement with an imperfect
indicator. They do not turn reviewer judgements into ground truth.

### Evidence audit

Both live reports and `agents --report RUN_DIR` add an offline check to
`summary.json` under `evidence_audit` and show its cases in `summary.md`.
Version 4 uses [context rules](data/context_rules.tsv) for every intent in
the English/Spanish and six-language datasets. The original `solved` marker,
default stop rule and saved responses stay unchanged.
For all ten multilingual intents the contextual rules also require the
subject or operation. A year such as `1984` by itself no longer supports a
heritage claim. The audit accepts evidence in any of the six languages,
so a match cannot establish that the answer is in the requested language.

The audit looks for the subject of a seasonal or scientific
claim, the outcome of an event and the connection between a value and its
qualifier. Selected terms must also occur in the same short clause. For
example, a distance from a different town or a vote to choose a tournament
host should fail the corresponding rule. Since v4, a line break (including
the boundary between title and snippet) also ends a clause. Numeric matches
exclude fragments of decimals and grouped thousands. These are conservative text
checks. They can miss paraphrases or accept claims without enough context.
Regrade both runs from copies of their original rows to change versions.

The audit checks a recorded match at the exact cited URL and source type.
For missed queries it checks the strongest single saved source. It never
combines evidence across pages. A `candidate` meets the intent-specific rules
within 480 normalized characters, tightened to 180 for a few ambiguous
dates and versions. A `partial` result has incomplete
or dispersed matches, or just a labeled question. In a tie between partial
sources for an unrecorded query, the audit prefers the most matching groups
and then a source without a question label. `partial_by_groups` counts them
by the ratio of matched to required groups. A single common word can qualify
as partial. The question label is specific to the Stack Exchange adapter.
`unconfirmed` lacks the
required evidence and `missing` lacks the saved source. The JSON separates
recorded candidates, matches on listed domains, time-sensitive topics and
possible misses. The original patterns overlap with the contextual rules,
so zero detected misses says little about recall. Inspect time-sensitive claims and source identity manually.
A candidate is a text match and can still be incorrect.

Use `agents --fixed-fetches --fetches 3` for a separate, fixed-budget run.
The benchmark preserves the earliest `evidence_at` and continues to read up to
three distinct result URLs in rank order, even after a snippet matches. Failed
reads spend a slot. The harness never retries one. Total calls, elapsed time
and tokens include those additional reads. The time to the first match stops
at that match. `recorded_candidates` tests the evidence picked by the original
policy. `any_candidate` also counts a different supporting result or page,
once per query, including `potential_misses` where no match was originally
recorded. Check `alternative` to inspect the saved source. A report-only
run cannot recover pages that were never fetched. Resume and paired comparisons
require the same policy.

Run the same `--report` version over both captures before comparing builds.
Reports include SHA-256 digests of the rules, scorer, metadata and original rows.
New collections also record the collector and executable hashes, order of query IDs,
resume positions, keyless mode and zero retries in the harness. A wrapper passed to `--bin`
is itself the hashed file. Use the actual binary when possible.

Collections with `fetch_attribution=returned_url_v1` use the URL returned by
Pírgano's `web_fetch` for the fetched source and keep `requested_url` if it
changed. When a tool omits a final URL the requested URL is the only one available.
The stored title and body are capped at six characters per requested token.
A shortened record has `recording_truncated=true`. The match test sees the
same text as offline replay. Legacy runs record the requested address and
may have scored a longer body. Rescoring cannot recover missing text or
redirects, so do not pair the two collection policies.

`--interleave-langs` is off by default, so existing dataset order and reports are
unchanged. When enabled it shuffles the language order once with `--seed` and
cyclically rotates that order per intent, keeping all languages of an intent
together (so `--limit` still selects whole intents) while balancing which
language goes first and avoiding Spanish always running second. It is recorded
as `interleave_langs` in `meta.json`; resuming a legacy run whose meta lacks the
field accepts the default `false`.

`--report` also derives coverage-failure diagnostics from the saved `warnings`
without network, using one primary cause per unsolved row (solved rows are
excluded). Existing `engines`/`paired` metrics and markdown columns are
unchanged; `summary.json` adds `coverage_failures.by_engine.<engine>` with
`n`, `unsolved`, `with_warnings`, `causes`, and `by_lang` breakdowns with the
same fields. Causes are `search_error`, `fetch_error`,
`no_provider_completed`, `degraded_providers`, `robots_disallowed`,
`no_matches`, `weak_match`, `fetch_warning`, `other_warning`, `other_error`,
`no_results`, and `evidence_miss`. Warning phrases come from Pírgano's
`compact_warnings`; unknown warnings are `other_warning`, and legacy rows or
engines without warnings fall back to errors/`no_results`/`evidence_miss`.
`summary.md` appends a `## Coverage failures` table with solved rate,
unsolved count, warning count and causes per engine and language, after the
existing tables.

The run directory contains `meta.json`, `rows.jsonl`,
`summary.json`, and `summary.md`. An empty `.collector.lock` protects
collection, resumption and report writes in the same directory. The lock
is released on exit. Leave the file in place. The collector hashes the
Pírgano executable before and after the run. A mismatch leaves the rows
and `invalid-meta.json` for diagnosis and blocks normal reporting.
`--report` re-scores a finished run offline
from `rows.jsonl` and `meta.json` without network or MCP processes. It rejects
incomplete runs, duplicate engine/query pairs, malformed rows and dataset
hash mismatches. Resume an interrupted run before reporting. After checking settings, the
binary and the recorded query prefix, `--resume` can discard an incomplete
last line lacking a newline. A corrupt complete line fails the run. Scoring,
freshness probes, paired comparisons, seeded MT19937 sampling/shuffling,
bootstrap intervals, and markdown/JSON report formats are ported to match the
Python implementation.

### New questions from MKQA

The standalone `mkqa` example measures whether the first search mentions
the expected entity. It uses [MKQA by Shayne Longpre, Yi Lu and Joachim
Daiber](https://github.com/apple-aiml-research/ml-mkqa) under
[CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). The
dataset stays outside this repository. Run these commands from
`tools/bench-search` with paths to two Pírgano executables.

```sh
cargo build --locked --release --example mkqa
bin=target/release/examples/mkqa
data=$(mktemp -d)
rev=f964fe1bac4d580cee3d4928572df1f676f8e656
curl -fsSL "https://raw.githubusercontent.com/apple-aiml-research/ml-mkqa/$rev/dataset/mkqa.jsonl.gz" -o "$data/mkqa.gz"
gzip -dc "$data/mkqa.gz" > "$data/mkqa.jsonl"
"$bin" "$data/mkqa.jsonl" --seed 290 --intents 40
```

The program checks the uncompressed SHA-256
`689d25fdfaa6f03080d4e97c8f5f4c12a2f0d54e49f12ecf01cb41647928bf43`.
The default invocation only reports the selection. Use `--show-queries`
for a private inspection. Freeze the builds, seed, exclusions and selection
hash before collecting results. To hold out the next 100 distinct entities
after a 40-question pilot, use `--skip-intents 40 --intents 100` for both
collection and verification. Keep the same seed, input, exclusions and
selection code. The offset applies after entity deduplication. Different
entities can still share topics. Freeze each sample before changing retrieval.

```sh
"$bin" "$data/mkqa.jsonl" --seed 290 --intents 40 --pause-ms 3000 \
  --live --baseline "$OLD" --candidate "$NEW" --out "$data/run" --keep-text
"$bin" "$data/mkqa.jsonl" --seed 290 --intents 40 --pause-ms 3000 --verify "$data/run"
```

If collection stops **between complete pairs** in a run with `--keep-text`,
use the same flags and executables, a fresh output directory and
`--resume-from`. For example, after the interrupted first command above,

```sh
"$bin" "$data/mkqa.jsonl" --seed 290 --intents 40 --pause-ms 3000 \
  --live --baseline "$OLD" --candidate "$NEW" --keep-text \
  --resume-from "$data/run" --out "$data/continued"
"$bin" "$data/mkqa.jsonl" --seed 290 --intents 40 --pause-ms 3000 --verify "$data/continued"
```

Stop the old collector before resuming. Current collectors hold a lock on
`rows.jsonl` even during pauses between pairs. Both existing logs must end at
the same complete pair. The collector checks the schedule, builds, settings
and ranks before launching MCP. It copies the prefix verbatim, pauses, and
continues at the next pair. In this paired experiment, a pending `in-flight` marker blocks resumption
because a request may already have reached a provider. Older traces lack
this marker, so only resume one if the interruption is known to have
occurred during the pause. The original directory remains unchanged.
A sibling file ending in `.continued` prevents two live continuations
from the same directory. Resume each time from the latest directory.
The `resumes` array in the new metadata records the start time, collector
digest, completed pair count and hashes of both prefixes at each restart.
Newer collectors record the prior rows' modification time as a timing
hint. Report interruptions alongside results. Both MCP processes start
with fresh caches and provider state after a break. Raw transport digests
and warning counts cannot be independently checked from redacted traces.
If both logs are complete and the process exited before saving a summary,
add `--reconstruct` to the offline `--verify` command. It prints a report
labelled `reconstructed_offline` and leaves the directory untouched. The
original end-of-run checks of executable identity cannot be recovered.

On a complete recording, `--verify DIR --diagnostics` adds a breakdown by
which build searched first, and by contiguous segment across restarts. It
reports counts of queries with Wikipedia or Wikidata in the eight results,
the source family of the first matching result in the top three and the
total characters in those three titles and snippets. These views reuse
the same pairs and can overlap. Use `all` for the overall comparison. The
diagnostic output contains no queries, excerpts or individual domains.

To check the support behind the matched names, use the same sampling
and pacing flags as the recording. The following commands run offline.

```sh
review() {
  "$bin" "$data/mkqa.jsonl" --seed 290 --intents 40 --pause-ms 3000 \
    --verify "$data/run" --review "$@"
}
review > counts.json
review --show-text > private-packet.json
review --ratings reader-a.json --ratings reader-b.json > support.json
```

Give each reviewer the private packet without the recording or any
build information. Use the same [rating sheet format](#blind-review-of-two-saved-runs)
as the internal benchmark. Each item contains the question, title,
snippet and normalized names found in that result. Assign `full` only
when the text supports the relationship and qualifications the question
asks for. A bare name can be `unsupported`. Keep the files private and
treat their contents as untrusted text.

The packet uses the first result with a match within ranks 1–3 on each
side. Identical cards share one judgment. The report retains all six
translations and all queries without a match in the denominator, shown
as `no_top3_mention`. Agreement uses the number of unique excerpts.
With two sheets, `support_change` compares the proportion of queries where
both reviewers found full support. It reports the rate difference, the 95%
interval from 10,000 paired resamples of whole intents, and counts by
language. The net direction per intent compares the number of translations
that have full support. Equal counts can conceal a gain in one language and
a loss in another. The interval holds the ratings and provider replies fixed.
This additional check cannot measure false negatives, actual correctness
or the content of a linked page.

Only `--live` launches MCP and sends the selected questions to providers.
Each build gets a separate temporary home and cache, keyless mode and
HTML engines disabled. Each query gets one search for eight hits, a 15 s
timeout, zero additional page reads and zero harness retries. Pairs are
shuffled by seed and executed sequentially. The first build alternates with
question and language index, balancing the order within each question and,
for an even sample size, within each language. `--pause-ms` sets the delay
after a call before the next request, including between builds.

Sampling keeps one example per Wikidata entity with a single matching
entity label in each of EN, ES, FR, DE, IT and PT. Names and aliases require
four alphanumeric characters. Questions containing a retained alias and
normalized matches to questions in the internal benchmarks are excluded.
The primary measure is the share of all pairs where the entity appears as
whole folded tokens in a title or a snippet among the first three results.
The fields are checked separately and snippets are limited to 1,200
characters. URLs and structured place fields contribute no matches.
Errors count as misses. A different entity per question supplies a negative
control. The 95% interval resamples questions 10,000 times with all six
translations together. Provider drift remains unmeasured. Subsets without
errors or warnings are descriptive and can be biased by provider selection.
This tests entity mentions on a restricted subset. It cannot verify an
answer, its context or its freshness. Official MKQA F1 uses a different task.

By default the public log contains counts, ranks and response digests.
`--keep-text` adds a sensitive `private.jsonl` with titles, snippets,
hostnames and any reported sources. Keep it private. The offline
`--verify` command requires that file and the original selection and pacing
options. It recomputes ranks, control ranks, paired counts, intervals and
file hashes. It cannot reconstruct the original transport response from
redacted data. A reported HTML engine invalidates the run. MCP omits many
source labels, so this check cannot establish which providers ran by itself.

### What one search gains by reading pages

Use `--read-top 1`, `2` or `3` and one executable to compare two views of
the **same response**. This mode is separate from the two-build experiment
above. The first command below selects a disjoint sample offline. The
second launches one keyless MCP server and can contact public search
services and up to two result pages per query. Both verification commands
use the saved recording without network access.

```sh
pages() {
  "$bin" "$data/mkqa.jsonl" --seed 290 --skip-intents 140 --intents 100 \
    --pause-ms 3000 --read-top 2 "$@"
}
pages
pages --live --bin "$NEW" --out "$data/pages" --keep-text
pages --verify "$data/pages"
pages --verify "$data/pages" --review
```

The collector issues a single `web_search` with eight results and a shared
page budget of 4,000 estimated tokens. It issues no separate `web_fetch`
and never retries. The current reader focuses long pages on the query and
caps each at about 1,800 tokens before the shared budget is applied. The
first two readable URLs can differ from result ranks one and two. The
engine can deduplicate, skip stubs, use a place's website or encounter
redirects. `pages_by_exact_result_rank` counts exact URL matches at ranks
1–8 after reading. `pages_without_matching_url` counts all remaining pages.

* `top8` counts the question when an accepted alias appears in the title
  or snippet of any of the eight results. The primary additional count
  `body_only` requires a matching body passage and no match in those
  previews. `top8_or_body` counts the union. `additional_rate` divides by all
  questions including failures and empty results. The 95% interval uses
  the same 10,000 resamples of whole intents as the paired experiment.
* Body matching excludes the page title field. It removes common Markdown
  destinations, URL syntax, image tags, fenced code and heading lines.
  It keeps link labels and separates lines and table cells. Each retained
  window has up to 600 characters and overlaps the next by 160. It must
  contain at least eight words, with at least four outside the name. Pages
  marked `focus_matched=false` only enter the looser count. The filter
  can miss short answers and still admit incidental names or navigation.
* `body_only_loose` drops those length and focus checks.
  `control_body_only` applies the primary test to an unrelated alias.
  `body_only_first_returned` counts gains from the first returned body.
  This last measurement holds the original read budget and any failed
  attempts fixed.
* The tool records absolute call duration and the byte count of parsed
  response text. The pause lies outside this timer. No extra search runs
  with page reads disabled, so the latency cost of enabling reads is
  unknown. `queries_by_page_count` covers zero to three returned pages.
  A query with results but no pages can have no eligible URL, a failed
  read or both. The compact API does not expose every attempt or cache hit.
  Warning categories can overlap.

On a saved `--read-top` capture, append `--diagnostics` to the offline
`--verify` command to check whether generated source or title lines
supplied any names. In the stored text the filter looks for a source cell
followed by the labeled title, optional date and optional section cells
with a closing bracket. It leaves unrecognized headers intact and counts
them in `unparsed_headers`. `diagnostics.without_breadcrumbs`
counts the remaining additional mentions and controls. Its
`same_first_body_passage` counts those additional mentions that retain
both the original passage and the matched aliases. The saved response,
summary and review stay unchanged.

With `--keep-text` the private trace also includes filtered page text and
URL digests. Treat this as sensitive, untrusted material. `--verify`
recomputes the preview and body matches, controls, URL-rank matches and
aggregates. The trace cannot authenticate wall times or reconstruct the
original web response. `--review` keeps the first matching preview fixed.
Only a query lacking any matching preview can gain a new card from the
first eligible body passage. Use `--show-text` and the same two-sheet
workflow as above. A page card has a blank title, so a reviewer may infer
its type. This review cannot detect whether reading a page corrects a
misleading preview. Use `--resume-from` with the original options and a new
directory after an interruption between completed calls.

#### Interruptions during a single call

A pending `in-flight` marker blocks normal resumption. For `--read-top`
only, after the old collector has stopped, you can explicitly give that
slot zero credit and continue **after** it. This avoids resending a request
whose completion is unknown. Use the same binary and original selection,
budget, pacing and `--keep-text` options. For example, for the selection
with 100 intents after skipping 140, run the following command only when
the next slot has an original interruption marker.

```sh
"$bin" "$data/mkqa.jsonl" --seed 290 --skip-intents 140 --intents 100 \
  --pause-ms 3000 --read-top 2 --live --bin "$NEW" --keep-text \
  --resume-from "$data/pages" --skip-interrupted --out "$data/pages-continued"
```

Both logs must have the same complete, verified prefix of N entries and
the marker must contain exactly N+1. The source stays intact. The new
directory records this slot in `meta.resumes[].skipped_in_flight` and
writes identical interruption markers in both journals. The next request
uses position N+2 with a fresh process and caches. The guarantee applies to
schedule positions. Distinct slots may contain similar questions. The
paired two-build experiment rejects this option.

Run `--verify` on the new directory with the original sampling options.
Interrupted slots stay in `n`, the interval and the blind review, with
zero credit. The report lists `interrupted` and `observed` when needed.
Only observed calls enter latency, empty result and error counts, and
`queries_by_page_count` sums to the observed count. In this case
`verified_queries` is also the number of observed calls. Report any
interruptions alongside the estimates. To assess sensitivity, divide
`body_only` by `observed` as well as by `n`. The worst-case change in the
credit rate from the missing observations is `interrupted / n`.

### `places-speed` — `pirgano serve` HTTP speed bench

```sh
bench-search places-speed --bin target/release/pirgano --out /tmp/after.json \
  --sample sample150.jsonl -n 150 -c 20 --rate 0.8 --locality \
  --compare /tmp/base.json
```

Options: `--bin`, `--sample`, `-n`, `-c` / `--concurrency`, `--rate`,
`--config`, `--locality`, `--web-engines`, `--out`, `--compare`, `--keep-cache`.

It starts `pirgano serve --bind 127.0.0.1:<free-port>` with an isolated cache
directory, polls `/health`, submits `/v1/search` requests over a small localhost
HTTP/1.1 client, and writes the same summary/row/good-URL JSON shape. Pass the same [local JSONL sample](../../docs/BENCHMARK.md)
with `--sample` for both builds. A fresh keyless environment is used for
every run. HTML engines require `--web-engines`. `--keep-cache` retains
that directory for inspection only. Supply a new output file for each run.
Before launching the server, `--compare` validates the baseline fingerprints,
sample, identifiers, locality, provider mode, concurrency and rate. Older
outputs without fingerprints need a new baseline run.

`errors` counts HTTP and response failures. `rows_with_provider_issues`
and `rows_without_completed_provider` also expose degraded or skipped
providers. In the comparison, `jaccard` measures common URLs divided by
the union across matching places. Retention uses the earlier set as the
denominator. Latency deltas are current minus baseline. Use an identical
sample, engine policy, concurrency, rate and locality. A changed configuration
is flagged so different builds can be tested with intentional config changes.
The URL threshold comes from Pírgano's own score and needs an independent
identity check.

### `places-quality` — place discovery quality

```sh
bench-search places-quality --sample sample150.jsonl --bin target/release/pirgano \
  --web-engines --typed --out new.jsonl
bench-search places-quality --sample sample150.jsonl --engines free-search --out free.jsonl
bench-search places-quality --sample sample150.jsonl --report --out new.jsonl
bench-search places-quality --sample sample150.jsonl --report --audit --out new.jsonl
bench-search places-quality --sample sample150.jsonl --report --audit --out new.jsonl --compare old.jsonl
```

Options: `--sample`, `--out`, `--report`, `--engines`, `--bin`,
`--web-engines`, `--batch`, `--typed`, `--free-search`, `--timeout`,
`--interval`, `--audit`, `--compare`. Output is JSONL `[query, hits, raw]` lines. `--report` prints the
same `{"n", "name_at_3", "page_at_3", "page_first", "empty"}` aggregate.

Use `--report --audit` for additional offline checks on the same JSONL.
It preserves those five values and adds counts over the first three results.
Each place contributes at most once per count. No query or result text
appears in the report. Version 2 records Unicode versions and hashes the
rules, the parsed sample reserialized as JSON in key order as supplied, and
the original rows file. Compare like versions and hashes for the sample and
rules.

- `whole_name_at_3` requires a full name or alias in the title or snippet.
  Word boundaries, case folding, Latin accents and punctuation are handled
  separately. `legacy_name_only` counts previous substring matches that
  disappear and `whole_name_not_legacy` counts newly admitted ones.
  `with_unsegmented_alias` counts places with at least one Han, kana, Thai,
  Lao, Khmer or Myanmar alias. A substring of continuous text that fails
  to qualify under any whole name is reported separately in
  `unsegmented_substring_only_at_3`. It does not get whole-name credit.
- `name_and_locality_at_3` requires two distinct, non-overlapping mentions
  in the same hit. Use `with_locality` as denominator. Only an explicit
  `address.locality` qualifies.
- `whole_name_outside_projects_at_3` requires a valid HTTP(S) page outside
  Wikipedia, its sister projects and OpenStreetMap. `legacy_page_only`
  and `outside_projects_not_legacy` reconcile the two page definitions.
  Legacy scoring admits missing URLs and has a shorter exclusion list.
- `wikidata_id_at_3` compares `wikidata_qid` with an explicit Wikidata URL
  or structured `place.wikidata`. A conflicting identifier rules that hit
  out. `wikidata_id_url_at_3` and `wikidata_id_structured_at_3` split
  URL and engine-reported matches. These counts can overlap. A name match
  with a different ID contributes to `name_with_conflicting_id_at_3`.
  `name_with_conflicting_id_only_at_3` excludes rows with a separate
  correct ID. The denominator is `with_wikidata_id`.
- `website_host_at_3` compares the URL host to the supplied `website`
  after dropping a leading `www.`. `website_path_at_3` also requires the
  same explicit nondefault port, if any, and the same path or a descendant
  path, ignoring query and fragment. This distinguishes separate profiles
  on a shared host when the reference provides a path. Use
  `with_website_host` as denominator.

Treat these as separate signals. A shared chain website, a homonym, a local
landmark mentioned in passing or a stale reference can still mislead.

On successful collection with Pírgano the command writes a second file
beside the trace, for example `new.jsonl.meta.json`. Keep both files.
`--report --audit` checks the row and sample hashes if metadata is present.
The offline `--compare` option requires metadata on both sides, matching
samples, collector binaries, pacing, timeouts, flags and provider mode.
Each signal counts the rows where both runs, just one run or neither run
matched. The denominator for locality, website and identity signals
includes only places with a usable reference. Empty results and conflicting
identifiers are adverse outcomes. Legacy captures without metadata can
still be audited individually. Provider conditions can differ between runs.

### `discovery` — live domain check

```sh
bench-search discovery --live --bin target/debug/pirgano
```

This mode requires `--live` and uses an isolated web profile with HTML
indexes. Set `--pause-ms` to change the 3100 ms delay between queries.
Warnings are retained even on successful hits. A result outside the
requested domain or missing its attribution makes the run fail after
reporting the remaining cases. `--bin` defaults to
`PIRGANO_BIN` or `target/debug/pirgano`. This live mode queries public indexes
through Pírgano's MCP server and is intentionally not exercised by offline
tests.

## Static datasets

The JSON files in `data/` preserve the original scripts’ data and IDs.
The provenance column gives their historical names.

| File | Provenance | Identity |
|---|---|---|
| `data/agents_queries.json` | `scripts/bench_agents_queries.py` | 200 queries, set hash `e4cb14da4151` |
| `data/agents_languages.json` | `scripts/bench_agents_languages.py` | 60 queries (10 intents × 6 languages), set hash `58da176e1f49` |
| `data/discovery_cases.json` | `scripts/bench_discovery.py` | 7 cases in original order |

The original set hashes are preserved in metadata checks and tests. The query
texts are not regenerated at runtime.

## Offline tests

`cargo test --locked --offline -j 1` runs the offline test suite:

- dataset shape, hashes, uniqueness, language counts, fresh categories, domains
- Unicode NFKD/NFKC folding, accent/case matching, evidence regex compilation
- Python-compatible MT19937 sequences, seeded shuffle/sample, bootstrap CI
- parser and date checks, scoring, paired summary and markdown output
- query selection and fake-engine agent policy (counts, timing, tokens, errors)
- reproducible seeded language interleaving without splitting intent pairs
- saved-warning coverage-failure causes by engine and language, legacy rows
- offline report generation and CLI tests with a local shell fake MCP server
- place query construction, locality, normalization, matching/page metrics,
  report aggregation, order checking, speed percentile/compare math
- discovery scope, attribution, identity-query and accent rules
- localhost HTTP content-length/chunked client behavior

No test makes network queries or requires Python.

## Scaling to 1000 queries

The frozen datasets contain 200 queries (100 intents × 2 languages) and 60
queries (10 intents × 6 languages); they remain unchanged. Reaching 1000 query
evaluations without inflating intents or inventing gold has two honest routes:

- **100 existing intents × 10 native-language variants = 1000 queries.** This
  keeps each intent as one statistical cluster: bootstrap intervals already
  resample intents, not queries, so translated variants do not create new
  independent samples. Each new language needs human-written query text plus a
  reviewed evidence rubric and authority domains; numeric/name evidence can be
  reused only after checking its regex and pages in that language. Do not
  machine-translate and declare the result gold, and do not count re-runs or
  paraphrases as new intents.
- **More independently authored intents**, e.g. 250 intents × 4 languages or
  500 intents × 2 languages = 1000 queries. This raises the effective sample
  size, but needs hand-written queries and gold evidence verified against real
  pages, ideally by a second reviewer. Real agent requests (with consent and
  privacy handling) are preferable to synthetic paraphrases; freeze a manifest
  with provenance and a set hash, and keep a held-out language/intent split.

Before expanding the set, use the failure-cause breakdown to separate provider
failures (`search_error`, `degraded_providers`, `no_provider_completed`,
`robots_disallowed`) from rubric or ranking misses (`no_matches`, `weak_match`,
`evidence_miss`). Offline work here intentionally adds no queries or labels and
makes no network calls; the 1000-query expansion is a labeling and validation
task, not a code-generation shortcut.

## Known gaps and intentional differences

- **Live availability varies.** Offline tests verify protocol handling with
  local MCP and HTTP servers. Run live checks separately and preserve
  coverage warnings when interpreting a change in scores.
- **Unicode script detection is range-based.** The places normalizer needs to
  know whether `unicodedata.name(ch)` contains `LATIN`; the Rust port uses Latin
  Unicode block ranges. Latin accents, ligatures, kana and CJK sample places are
  tested, but exotic scripts/modifier letters may differ.
- **Case folding is a curated mapping.** Common expansions (`ß`→`ss`, final
  sigma, ligatures, Armenian `եւ`) are mapped; full Unicode casefold tables are
  not embedded. Query-set/place fixtures match the original.
- **Regex dialect.** Evidence matching uses `fancy-regex` (backtracking plus
  lookaround) to cover Python `re` constructs such as the World Cup lookarounds.
  Rare Python-only regex semantics could differ; all dataset patterns compile
  and are tested.
- **Python `sum`/rounding details.** CPython 3.12+ compensated float summation
  and `statistics.mean`-style exact summation are emulated; a synthetic
  44-row report was checked byte-for-byte against the Python report.
- **Speed HTTP error text.** HTTP failures are recorded as `HttpError(...)` text
  rather than Python `urllib` exception `repr`; error counts and summary math
  are preserved. The localhost client handles Content-Length, chunked bodies,
  and connection close; it is intentionally not a general TLS client.
- **Small CLI/meta serialization differences.** Invalid option timing validation
  exits with status 1/message instead of argparse status 2/usage; default
  JSON `timeout_s` is emitted as `60.0` where Python argparse kept integer `60`.
  Resume comparisons treat numeric values equivalently.
- **Subprocess termination.** The speed server is terminated with `SIGTERM`
  (via `libc` on Unix), polled for up to 5 seconds, then killed, matching the
  original timeout behavior.
