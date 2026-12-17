# Compare two Pírgano builds

This Rust CLI runs the executable in a temporary home with cleared configuration
and a fresh archive. It runs recorded searches locally. It never needs a model,
browser or live social account for the regression suite. Run from the repository
root with a current Rust toolchain.

## Package the evaluation tools

On Linux you can build all five tools in a common Cargo target directory.
The packaging step needs Bash, jq, GNU tar, gzip and GNU coreutils.

```sh
export CARGO_TARGET_DIR="$PWD/target/eval-tools"
cargo build --locked --release -p pirgano-eval
cargo build --locked --release --manifest-path tools/bench-search/Cargo.toml --bin bench-search --example mkqa
cargo build --locked --release --manifest-path tools/bench-replay/Cargo.toml
cargo build --locked --release --manifest-path tools/bench-documents/Cargo.toml
bash scripts/package_eval.sh "$CARGO_TARGET_DIR/release"
```

The archive under `target/` contains the CLI tools, documentation, the
Canarias recipe and the public BOE fixtures identified by the manifest.
Use `PIRGANO_PACKAGE_DIR` to select an output directory. Verify the archive
using its adjacent SHA-256 file and run `sha256sum -c SHA256SUMS` inside
the unpacked directory. Supply the Pírgano executable separately. The
external data for MKQA, private examples and recognition models stay
outside the package. The [quick start in Spanish](../../packaging/eval/README.md)
shows how to run it without Cargo.

## Measure local speech and OCR

Use the optional social build and local workers to collect outputs on the
same labelled clips for each build. Keep inputs, outputs and labels private.
For example, store this array in `labels.json` and provide one matching
`sample_01.json` per directory.

```json
[{"id":"sample_01","lang":"es","transcript":"Llegamos al puerto","ocr":["Puerto Norte","Salida 27"]}]
```

```sh
mkdir -p old new
"$OLD" extract --media sample_01.webm --transcribe --ocr > old/sample_01.json
"$NEW" extract --media sample_01.webm --transcribe --ocr > new/sample_01.json
cargo run --locked -p pirgano-eval -- recognition \
  --references labels.json --outputs new --baseline old
```

Omit `--baseline` to score one build. Each record requires a unique ASCII
identifier (letters, digits, underscores or hyphens), a two- or three-letter lowercase
language and at least one of `transcript` or `ocr`. Order OCR lines by their
expected first appearance, following the extractor's consecutive-sighting
merge. Use `""` for a silent audio track and `[]` for a scene without text.
Include enough detail in that scene for the sampler to retain a frame.
Use local files or binary stdin. An unavailable or failed branch invalidates
the run. Empty results require an explicit `empty` branch plus evidence that
the modality ran. For speech this is a recorded engine and language, and for
OCR it is a retained frame. A missing track, a completely flat frame rejected
by the sampler and an empty legacy result without branch status cannot score
as clean negatives. Request multiple branches or use stdin for such tests.

The v2 scorer checks evidence offsets, text hashes, timing, media item and
source attribution. The requested speech language must equal the label or
be `auto`. Each pair must have identical language settings and the same
engine, either `tinyasr` or `whisper.cpp`. The report groups those settings
in `speech_runs`. Saved JSON alone cannot prove that both inputs or models
were identical. Keep a separate manifest of the input, executable and model
hashes for both runs.

Scores pool edit distances and reference lengths by language and branch.
Speech uses word error rate (WER) except for Japanese, Chinese (including
Cantonese), Thai, Lao, Khmer and Burmese, which use character error rate
(CER). OCR uses CER. Normalization uses NFKC, lowercase, ß → ss and ς → σ.
WER splits on non-alphanumerics. CER keeps alphanumeric Unicode scalars.
Extra normalized text on a blank reference adds insertions to the numerator.
A group of only negative controls has a null error rate. `exact` and
`nonempty` use normalized text. Check `raw_nonempty`, `false_positive_samples`
and `negative_changes` for any text emitted on controls, including punctuation
that disappears during normalization. Equal edit counts can mask different
words. `same_normalized_text` checks the normalized sequence and
`same_segments` checks the complete output rows including timestamps and
any OCR boxes and confidence values. These checks measure reproducibility.
They do not grade timestamps or box positions against ground truth.

### Controlled OCR checks

The `ocr-controls` command renders generated signs and scenes without text
in a temporary directory. It needs FFmpeg with drawtext, two local fonts,
the [optional OCR worker](../../extensions/ocr-rs/README.md) and its three
environment variables. A comparison passes the same PNG and model paths
to both workers. The executable never downloads a model.

```sh
cargo build --locked --release -p pirgano-eval
cargo build --locked --release --manifest-path extensions/ocr-rs/Cargo.toml
worker=extensions/ocr-rs/target/release/pirgano-ocr
target/release/pirgano-eval ocr-controls --worker "$worker" \
  --font "$LATIN_BOLD" --japanese-font "$JAPANESE"
target/release/pirgano-eval ocr-controls --challenge --worker "$worker" \
  --baseline "$OLD_WORKER" --font "$LATIN_SERIF" --japanese-font "$SECOND_JAPANESE"
```

The [regular set](fixtures/ocr-controls.json) includes 92 upright or sideways
labels and 28 scenes without text. The challenge set has 120 small or faint
labels and 40 different negative controls. It uses a different resolution.
Use fonts with coverage for the labelled characters. The test compares
concatenated lines exactly, preserving whitespace, case and punctuation.
Any text on a negative control counts as a false positive. Check both the
per-group `lost` counts and the changes in false positives. Compare
`inputs_sha256` for the worker binaries, model files, fonts, runtime and
ordered images before interpreting differences. This suite covers generated
images. Run `recognition` on a separate labelled video corpus to measure the
combined effects of decoding, sampling and OCR.

## Repeat the CI check

```sh
cargo build --locked -p pirgano -p pirgano-eval
eval_bin=target/debug/pirgano-eval
out=$(mktemp -d)
"$eval_bin" check --bin target/debug/pirgano --base-only --out "$out/common.json"
cargo build --locked -p pirgano --features social-extract
"$eval_bin" check --bin target/debug/pirgano --social --out "$out/social.json"
```

The evaluator embeds the pinned reference. Run `check --bin PATH` for the
54 common scenarios on either binary. Add `--base-only` to fail when the
extension is unexpectedly present, or `--social` to require it and run all
71 scenarios. Each invocation prints a
JSON verdict with counts of unchanged, changed, missing and added cases per
family, per-query DCG changes and differing fields. A failed scenario or
changed output returns a nonzero exit code. The optional `--max-bytes N`
also fails if the executable exceeds N bytes. When the run completes,
`--out` saves the snapshot and verdict even if comparison or size checks
fail. It refuses to overwrite an existing report. An incomplete run may
stop before writing a snapshot.

The 0.2.3 reference uses the native executable. Its 71 scenarios cover
30 recorded ranking queries, seven fixed-clock searches, two MCP tool sets,
six profiles, 17 social fixtures and nine local workflows. The additional
searches use `replay --details` to check locality, freshness, deduplication,
domain limits and offline source metadata. Social fixtures exercise post identity,
metadata, comments, captions, evidence, resources, archive lookup, search and
rejections. The workflows run a local HTTP origin to exercise research,
linked pages, robots and domain filters, site maps, single-page directories, automatic and structured
extraction, change tracking and profile isolation. The checks verify
content digests and source attribution before normalizing ephemeral ports.
The evaluator checks error reasons, ranking metadata, MCP descriptions,
instructions, schemas and per-field fingerprints. It excludes
capture time from content comparisons. It records binary size, SHA-256, version
and selected timings separately. Timings and executable hashes can change
without a quality failure.

For a new experiment, run the **same evaluator** on the old and new binaries
with identical options. Use fresh output filenames. Omit `--social` for standard
builds. To compare two saved snapshots of the same suite, use
`pirgano-eval compare OLD.json NEW.json --out diff.json`.
Comparisons reject incompatible datasets, missing or added scenarios
and changed fields. A difference requires inspection even when mean DCG@10
improves. Review intentional contract changes before refreshing the baseline
and its separate SHA-256 assertion in `src/check.rs`. The reference records
the version and executable digest of the original run. New binaries can
have different versions and digests.
Keep private inputs and reports out of version control. Hashes can identify
known inputs.

## Measure performance alongside output quality

```sh
"$eval_bin" bench ./old/pirgano ./new/pirgano --rounds 20 \
    --social --contracts --workflows --out "$out/performance.json"
```

Use the same build profile and enabled features on both sides. A warm-up pair
sets the expected outputs for each executable. Measured pairs alternate which
binary runs first. Each side starts a fresh evaluator and isolated CLI or MCP
processes. A changed binary or unstable output within a side stops the test.
Differences between sides fail the comparison after writing the report.
The `suite_p50` field includes the change in microseconds and the ratio of
candidate to baseline. Time has no pass/fail threshold by default. To enforce
a local budget, add `--max-slowdown-pct 10`. A candidate median exactly 10%
above the baseline passes this example. The report is saved on a budget failure.
Use `--max-stage-slowdown-pct` to check the medians separately for ranking
and each other requested stage. The command runs ranking alone when the
three suite flags are omitted. Use `--max-bytes-growth-pct` for relative
executable size growth. On Linux, `--max-cpu-growth-pct` and
`--max-rss-growth-pct` check the corresponding resource medians. The
`violations` array lists each exceeded budget. Set a limit only after
checking the normal variation between two runs of the same executable.

The JSON retains every sample and nearest-rank p50, p95 and p99 by stage.
For each metric, `paired_candidate_over_baseline` gives the middle half
of the ratios computed within rounds. A zero baseline is counted separately.
The original suite and stage budgets compare the two independent medians.
Both benchmark commands record the OS, architecture, process parallelism,
load averages when available, and whether both executables have the same digest.
Suite wall time includes CLI startup for the scenarios and excludes the initial
version and binary hash checks. On Linux, child CPU time includes the version
probe. Peak RSS refers to the largest child process in KiB. Memory shared or
held concurrently by other processes is outside that measure. At 20 rounds
p99 is simply the slowest run. Repeat on an idle host before drawing performance
conclusions. This benchmark uses only bundled fixtures.

### Measure individual social extractions

```sh
for jobs in 1 8; do
    "$eval_bin" bench-extract ./old/pirgano ./new/pirgano --rounds 20 \
        --jobs "$jobs" --out "$out/extract-$jobs.json"
done
```

Both binaries need the social extension. Each pass runs all 17 synthetic
posts once on each side, alternating which build runs first and rotating
the fixture queue. With 20 rounds per command these two commands time
1,360 CLI invocations. Each uses a fresh process, home and archive.
The timer starts after writing the input files and includes startup, output
transfer and the index write where requested. The runner waits for all
pipes to close, then checks for exit under the same time limit. No pass is
discarded. The selected number of jobs is the concurrency ceiling within
a build. Use `--large` to append an eighteenth fixture containing 4,096
synthetic discussion comments. The fixture hash then includes the generated
input. The CLI's normal limit on returned comments still applies.

The report keeps separate nearest-rank percentiles for successful
extractions and expected rejections. Each block contains a `wall_us` array
in fixture order. On Linux, `wait4` also records CPU time and peak RSS for
each child process, including any children it waited for. Peak RSS is the
maximum for one process. It may include resident memory inherited at
startup. Every exit code and JSON response is compared with the first
baseline response for that fixture after sorting object fields and
dropping the top-level `captured_at`. Review the zero-based indices in
`changed` against `fixtures`. The report records differences in stderr
by digest. Those differences fail successful cases. On expected rejections
the old wrapper emitted an additional diagnostic, so use `--strict-stderr`
to enforce equality there too. Missing evidence or a wrong status also
fails the run. Run `check --social` separately to test the frozen reference.

The optional `--max-slowdown-pct` applies to the pooled successful extraction
median. To catch a localized regression, set `--max-fixture-slowdown-pct`.
It covers each fixture independently, including rejection paths. A fixture
fails if more than half of its pairs exceed the specified percentage.
A positive duration against a zero baseline counts as exceeding the limit.
`fixture_stats` gives the distributions in baseline and candidate order,
plus the quartiles of paired wall-time ratios. Use at least 20 rounds for
timings. Use a short run with the same binary on both sides to check the
harness and a full run on an idle host to estimate normal variation.
Archive queries, live acquisition, decoding and recognition are separate
tests. Older binaries still require their original runtime and side files.

## Optional local inputs

- `--social --corpus POSTS.json` replays TikTok snapshots from a `videos` array
  of item objects. It tests full captions, Unicode offsets, evidence hashes,
  metadata and archive retrieval. It cannot measure live provider availability.
- `--labels LABELS.json` adds a lexical place-name check for that corpus.
  Supply a `videos` array with one record per post ID. Each record has a
  `places` array of objects with a `name` and optional string `aliases`.
  The optional `kind: "not_place"` marks a negative control with no targets.
- `--social --media CLIP.webm --seconds 3` adds file, stdin and automatic
  input runs. Use an authorized, sequentially decodable clip and the same FFmpeg
  and ffprobe versions on both sides. The check compares selected frames and
  timings. It does not evaluate speech or OCR model accuracy.

On Unix with FFmpeg and ffprobe installed, exercise the decoder, worker
and export error paths without a corpus or weights. This generates temporary
WebM clips with test patterns and tones and uses stand-ins for the local
recognizers. CI runs these tests separately from the frozen suite.

```sh
cargo test --locked -p pirgano --features social-extract --test media_offline -- --include-ignored
```

On Linux, add `--test capture_offline` before the final `--` to exercise the
loopback receiver. The fixture emulates the tab and checks cancellation,
session validation and the TikTok and YouTube handoffs. Actual tab selection,
browser permission dialogs and site playback still need a desktop test.

Read `cases["social/mentions"]` at two levels. The five top-level counts give
one vote to each labelled place. `by_video` gives one vote to each post with
at least one label. It reports posts with any match, posts matching every
label and the mean of the per-post fractions. Posts without targets contribute
to neither of these fractions. The mean is null if there are no positive posts.

- `preview`, `full` and `with_stickers` look for a name or alias in the first
  160 characters, the full caption and the full caption plus separate stickers.
  The historical check folds case, normalizes Unicode and removes punctuation
  and whitespace. It can match a substring of another word.
- `name_top5` and `name_or_alias_top5` check whether the original post is
  among the first five archived passages for the name or any accepted alias.
  Every returned passage must match its evidence hash.
- `not_place_controls` counts distinct negative posts returned and how many
  primary-name searches included one. Alias searches are conditional, so this
  diagnostic excludes them. A zero count only applies to those searches.
- `outcomes_sha256` detects a trade of one matched label for another even
  when the totals stay equal. The digest covers the ordered Boolean outcomes.

These are measures of text availability and retrieval. Branch identity,
precision and coordinates need independent labels. Re-score both binaries with
the same evaluator before comparing reports from different versions.

On Linux, where user namespaces are available, prefix each `run` with
`unshare -Urn` for offline runs. With `--workflows`, bring up loopback in
the namespace so the local origin is reachable.

```sh
unshare -Urn sh -c 'ip link set lo up && exec "$@"' -- \
  "$eval_bin" run --bin target/debug/pirgano --contracts --social --workflows \
  --out "$out/isolated.json"
```

Use only trusted binaries. The harness itself is not a sandbox.

## Other native tools

- `pirgano-eval tiktok --bin target/debug/pirgano [--corpus POSTS.json]`
  checks the packaged social CLI on synthetic posts and optional snapshots.
- `pirgano-eval tiktok --bin BIN --saved DIR --archive INDEX --expected N`
  checks the original per-post JSON exports against a read-only SQLite archive.
  Include any error exports in `N` and set `--expected-errors K` for their count.
  This mode verifies the complete records, timed evidence and selected search
  hits without requesting fresh pages. See the [archive check](../../extensions/social/README.md)
  for the expected file names, privacy considerations and limits.
- `pirgano-eval fixtures RECORD_DIR GRADES.json OUT.json --queries 30`
  builds ranking data from fusion records. Grades are integers 0–2 keyed by
  query, tab, URL. Review URLs, snippets and queries before sharing any fixture.
- `pirgano-eval mcp-smoke --bin target/debug/pirgano [--full]` measures
  compact UTF-8 schema and instruction size. Optional pairs of tool names and
  JSON argument objects invoke tools and may access the network.
- [Search benchmarks](../../tools/bench-search/README.md) cover agents,
  language suites, domain discovery and places. Live results can vary.
- [Document benchmarks](../../tools/bench-documents/README.md) use a local HTTP
  server for seven frozen BOE scenarios, with cold CLI and warm MCP checks.

## Compare live keyless searches

Build the [search benchmark](../../tools/bench-search/README.md) once. Run the
executables sequentially with the same settings, a fresh home per run and the
HTML engine pool disabled. Both runs use public network services.
Run both on the same date, pass actual executables and keep the same build
of the harness. Remove `--limit 40` for all 100 intents in two languages.

```sh
bench=tools/bench-search/target/debug/bench-search
out=$(mktemp -d)
for build in old new; do
    "$bench" agents --engines pirgano --bin "$PWD/$build/pirgano" \
        --interleave-langs --limit 40 --seed 290 --out "$out/$build"
done
target/debug/pirgano-eval keyless "$out/old" "$out/new"
```

The comparison checks the dataset hash, query order, engine settings, budgets,
completeness and dates. `--allow-date-drift` explicitly allows and counts
different dates. Use `--allow-legacy` only after independently checking
older captures that lack the keyless or retry settings. An explicit
contradiction always fails. Preserve the command, settings and binary
checksums separately for those runs. A search timeout with missing provider
warnings increments both `search_errors` and `diagnostics_unavailable`.

The top-level changes per language use the original regex match. The
`context` section compares recorded candidates under the same evidence audit.
Recompute both with `bench-search agents --report DIR` if the grader changes.
Scores are paired by query, with bootstrap sampling by intent. The subset
without tool errors can still have provider warnings. Inspect both, especially
changes in the mix of snippets and fetched pages, before attributing gains to
the new build. Live comparisons include provider drift. Frozen replay isolates
the ranking stage from network conditions.

`by_category` gives the same paired breakdown for each subject. Inspect
`context_page_on_listed_domain` to count only selected passages from pages
whose domain the dataset lists for the question. A listed domain or a text
match cannot establish that the answer is correct. Many categories have
few independent intents. The intervals are descriptive and unadjusted for
multiple comparisons. Check `fetch_attribution` because older collectors
only recorded the requested URL. A change in that policy requires two fresh runs.

For a [single-call comparison](../../tools/bench-search/README.md#one-search-with-pages-included),
use the same `--inline-pages` setting and shared page budget on both
runs. The primary metric is `context_any` over the entire reply. No early
stop or follow-up tool call can change which sources are available.
The reports must identify the same collector, page accounting and
one-call scoring implementation. Use `bench-search inline-review` to
rate support in previews and included pages from one of those responses.

For a second experiment, add `--fixed-fetches` to **both** collection commands
and use fresh directories. The harness continues reading distinct URLs after
the first match up to `--fetches`. Compare `context` (the originally recorded
match) with `context_any` (any saved source passing the same rules).
The latter measures text availability. It includes `candidates`,
`recorded_with_alternative` when a better source was saved, and
`potential_misses` when the original policy chose nothing. Only the first
group counts towards the primary score. Changing the collection policy
requires a new pair of runs.

### Estimate variation between live runs

For a separate assessment of whether the recorded passages answer the
questions, export a [blind review](../../tools/bench-search/README.md#blind-review-of-two-saved-runs)
from one complete pair. Select the pair and seed before reading the outcomes.

Collect a second pair in reverse order. The following example makes four
independent collections, each in a fresh directory. It uses no retries.
Set the pause to a rate the selected services can sustain, and use the same
value for every collection.

```sh
out=$(mktemp -d)
for run in new-1 old-1 old-2 new-2; do
    build=${run%-*}
    "$bench" agents --engines pirgano --bin "$PWD/$build/pirgano" \
        --interleave-langs --seed 290 --fixed-fetches --pause 0.6 --out "$out/$run"
done
target/debug/pirgano-eval keyless "$out/old-1" "$out/new-1" \
    --repeat-baseline "$out/old-2" --repeat-candidate "$out/new-2"
```

The original fields describe the first pair. Read `stability.all` for both
pairs. Each of `before` and `after` contains the two candidate counts.
`stable_gains` lists queries that failed the context check on both baseline
runs and passed on both candidate runs. `stable_losses` lists the reverse.
`before_flips` and `after_flips` show changes between runs of the **same**
executable. These can overlap. In `empty_results`, a gain in empty results
means a loss of coverage. `started` and `resume_after_rows` follow argument
order (old-1, new-1, old-2, new-2).

`timing.order` lists the actual sequence by local start time. Collect on
the same host without a clock change. A reversed second pair reduces the
risk from always running one binary first. It also makes one pair of
repeats further apart. Check `timing.repeat_gap_seconds` before comparing
flip counts. A gap more than twice as long triggers a warning, as do an
unbalanced order and missing or nonempty resumption history. The start
times alone cannot establish that the recordings did not overlap.

`stability.by_category` gives the breakdown by subject.
`stability.excluding_fresh_queries` omits questions marked as time-sensitive
in the dataset (news and releases). It cannot detect all outdated evidence.
Audit versions 2 through 4 are readable. The grader and rules must match across
the whole comparison.

`delta` averages the two paired differences in `delta_by_round`. Review
each round because large swings can cancel in the mean. The 95% bootstrap interval
keeps every repetition and translation of an intent in the same sample.
Two rounds of 200 queries still represent 100 independent question groups.
The interval describes sensitivity to the question sample. Repeating the
test can reveal provider variability, but cannot eliminate its effects.
The evaluator rejects reused start times, byte-identical row files, mismatched executable fingerprints
and incompatible settings or graders. All four runs must have an audit and
collector fingerprint.
