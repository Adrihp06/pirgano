# Recalculate the experimental 0.2.3 search measurements

These four CSV files retain decisions and counts from 16–17 December
2026 UTC. They contain no query text, result text, URLs, provider records
or media. Use them to audit the arithmetic without contacting any service.
The inputs cannot recreate a search, verify an answer or reassess a
reviewer's judgment.

From this directory, use stable Rust 1.88 or later. The
verifier has no package dependencies. The checksum step uses GNU
`sha256sum` or `shasum -a 256 -c SHA256SUMS` on macOS.

```sh
sha256sum -c SHA256SUMS
dir=$(mktemp -d)
rustc --edition 2024 -D warnings verify.rs -o "$dir/pirgano-scores"
"$dir/pirgano-scores"
```

The verifier checks column order, unique question and language pairs,
denominators, card reuse, grade consistency and the totals for the
comparisons below. It calculates a 95% percentile interval for each
headline paired difference. It builds the
empirical distribution of differences per underlying question, then
convolves it once per question. This enumerates the bootstrap distribution
without Monte Carlo noise. The reported endpoints can differ slightly
from the 10,000 seeded resamples in the main report. Translations and
both passes of the same question always stay together. The intervals
describe sampling variability across the observed questions with the
replies and grades held fixed. They do not model changes in providers
or disagreement among reviewers. With only ten groups the six-language
development panel has limited resolution. For call duration and bytes
the p-th percentile is the observation at one-based rank
`ceil(p * n / 100)` in ascending order, including for p50.

## How to read the files

An `intent` identifies an underlying question **within its suite**.
The 2,060 rows cover four panels. Only `internal` (100 question groups)
uses the same question numbers across files. Both builds in
`relevance.csv` use this panel. The `six` development panel has ten
groups, reuses topics from `internal` and repeats one English query
verbatim. The `external_pairs` and `external_reading` panels each contain
100 groups and use disjoint questions. Never join these panels by
`intent` alone or pool the 310 panel-specific groups as independent
observations. A card number is local
to a single review packet. The two one-call panels have separate packets.
Zero denotes a missing card. `absent` means that no text was sent for
grading at that position. The other four values are the original model
judgments of the visible text. The strict criterion requires two `full`
judgments for the same card. A positive grade can still describe stale
or incorrect information.

* **one-call.csv** has 200 internal and 600 external positions. It records
  two views of the same `web_search` with up to eight results and two pages.
  Internal matches use the V4 context rules. External matches require an
  alias in a preview or a qualifying body window. `preview` and `body`
  are separate binary flags. Their union is the second view. The
  `card`, `reader_a` and `reader_b` fields always describe one passage.
  If `preview=1`, it is the first qualifying preview, even if a page
  also qualifies. Otherwise it is the first qualifying page passage.
  A joint full grade counts in the preview view only for a preview
  card. Adding page text can increase full support only if `preview=0`.
  Grades apply to the original passage before any filtering.
  `filtered_union` repeats the automatic test after excluding generated
  headers. The internal check also strips common link destinations.
  The external check starts from text that already had these stripped.
  `pages` includes unfocused
  pages, which were excluded from evidence. `call_ms` and `response_bytes`
  refer to the entire response. The one interrupted external position has
  `observed=0`. It counts in the denominator with zero credit. Exclude its
  placeholder zeros when calculating latency or the empty-response rate.
  The value `na` marks columns that do not apply to a panel.
  * For `internal`, `first_selected` records whether the original
    pattern-based selection also passed the V4 audit. It can miss
    qualifying passages elsewhere in that response.
  * For `external_reading`, `preview_rank` and `control_rank` are the first
    preview ranks containing the expected and unrelated names respectively.
    `body_rank` is the first qualifying page in returned order.
    Zero denotes no match. `body_control` records an unrelated name in
    any qualifying body window. `added_wikipedia` flags a page-only
    match first supplied by Wikipedia. `pages_matching_top2` counts
    returned pages whose final URL matched either of the first two
    preview URLs exactly. `segment` is 1 before the interrupted request,
    0 for that position and 2 after resumption.
* **separate-reads.csv** covers two rounds, each with a search and up to
  three separate page attempts. The four flags denote the original
  selection passing the V4 context audit for the starting executable
  (`start_a`, `start_b`) and the Linux package (`package_a`,
  `package_b`). The corresponding `_attempts` and `_reads` count
  attempted and successful page calls. Each failure uses one attempt.
  The 60-row six-language development panel is analyzed separately.
* **relevance.csv** grades the first three positions in round B for
  both executables. The numerator credits a position when both model
  sessions marked the same card `full` or `partial`. The denominator is
  600 positions per executable, even when fewer results came back.
  Identical question, title and snippet triples share a card number.
  Full support per query requires two `full` judgments at one position.
  The `_proxy` flag records whether the URL is on a listed domain or
  the text matches at least half the pattern groups. The `_empty_or_path`
  flag identifies an empty snippet or a documentation path label for
  the separate sensitivity calculation. Absent positions have both
  flags set to zero. Agreement and binary Cohen's kappa count each
  distinct card once. Precision counts every position.
* **external-pairs.csv** compares two development builds on 600 external
  positions, with no page reads. For each build, `n` is the number of
  returned results. `rank` and `control` record the first matching rank
  for the expected name and for an unrelated name. Zero denotes no match
  in eight. Reviewers graded only the first matching preview in the top
  three. These were separate sessions of the same model family.

The main evaluation notes document the build fingerprints, capture
interruptions, sources, reviewer assignments and differences between
experiments. Compare each pair within the row that defines it. The
tables omit the early pilots, separate passage-review samples, provider
replays, historical DuckDuckGo batches and non-search benchmarks.
