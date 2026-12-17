# Pírgano 0.2.3 evaluation notes

These are local measurements of experimental builds. The [agent benchmark](BENCHMARK.md)
describes the query sets. The [Rust evaluator](../crates/pirgano-eval/README.md)
describes the offline checks. The version string alone cannot distinguish
builds from a working tree. Each comparison below specifies its own baseline.

## What a web result means

A search can return the right article, omit the answer from its preview,
or show an answer from a different source. The measurements below answer different questions.

* **First selected passage.** The agent selects the first title and snippet,
  or the first retrieved page, matching all the original pattern groups.
  The offline version 4 audit then checks proximity, numeric boundaries,
  context and question-only snippets. A candidate is a passage worth checking.
  This test cannot establish truth, completeness, authority or currentness.
* **Any saved passage.** With `--fixed-fetches`, the collector keeps that
  first choice and also tries up to three distinct result URLs in order.
  A failed read consumes an attempt. `bench-search depth` checks the saved
  text at each budget. This gives the coverage available to a selector
  that could recognize better passages. It does not measure a deployed agent.
* **Preview relevance.** Two masked readings cover every available
  top-three position on the second internal comparison. A useful lead
  may still lack an answer. Missing positions earn zero credit.
* **A name in the first three search results.** The paired external
  comparison checks titles and snippets only. It also distinguishes
  a name appearing in the text from support for the requested relation.
* **Pages in the first response.** Asking for pages inside `web_search`
  makes it possible to measure how much they add within one tool call.
  The two views share the same previews and the same elapsed time.

The live comparisons used keyless search with HTML engines disabled and
zero harness retries. A separate offline study used historical DuckDuckGo
batches. Pírgano can use public services including Wikipedia,
Wikidata and Mwmbl. A single search can contact multiple providers. A cooldown
or a provider returning zero results can leave the search empty. A clean tool
response alone does not establish that all providers answered.

Unless a section specifies an exact calculation, intervals below use
10,000 seeded bootstrap resamples of the underlying questions. Each
resample keeps translations, paired outcomes and any repeated rounds
together. These intervals describe variation over the empirical mix of
questions, holding the replies and grades fixed. They exclude drift
between runs and disagreement between reviewers. For timings and byte
counts in the one-call experiments we report the nearest-rank percentile.

## Development benchmark and blind review

The first controlled comparison used two passes of 100 intents in English and
Spanish. Both builds reported 0.2.3. The starting executable had SHA-256 prefix
`37f5bc326788` and the intermediate build had prefix `4034a76ed5de`.
The two pairs ran in opposite orders, with separate server state and the
same seeded query order, eight results, up to three reads and a 15-second
tool timeout. The gap between queries was 0.6 seconds for this diagnostic.
All runs completed on 2026-12-16 UTC.

| Queries passing the contextual check | Starting build, runs 1 / 2 | Intermediate build, runs 1 / 2 |
|---|---:|---:|
| First selection, out of 200 | 86 / 87 | 116 / 116 |
| English, out of 100 | 50 / 51 | 64 / 64 |
| Spanish, out of 100 | 36 / 36 | 52 / 52 |
| First selection on a read page from a listed domain, out of 200 | 12 / 12 | 31 / 30 |
| Any saved source, out of 200 | 94 / 95 | 124 / 125 |
| Empty result lists, out of 200 | 14 / 11 | 16 / 15 |

The paired difference in first selections averaged **+14.75 percentage points**.
The 95% bootstrap interval was +8.25 to +21.75 points. Each of the 10,000
draws resampled whole intents with their languages and both repetitions held
together. The interval describes variation across questions. It leaves out
provider drift and time effects. The fixed query set and the scoring rules
were used during development.

Technical lookups and software releases accounted for much of the gain.
Health remained at 5/14 and legal queries at 3/14 in each run. News fell
from 3/14 to 1/14. For software, “newest series in a catalogue” does not
guarantee the latest stable release from the publisher. A source on a listed
domain may be dated, and a valid alternative source may be outside the list.

For the second pair, one language per intent was selected with seed 290.
Two separate runs of the same Sonnet model independently graded the 66
distinct masked excerpts. Both marked the selected excerpt fully supportive
on 24 of the 100 starting queries and 42 of the 100 intermediate queries.
The full denominator includes queries without a candidate. The two reviews
gave the same grade to 61 of the 66 excerpts. This is a check
of support in the text shown, with shared model biases and occasional
truncation. There was no independent human fact check.

In a separate six-language development set, the first selection passed
40/60 in both starting runs and 38/60 in both intermediate runs. Across
all saved sources those figures were 43 and 44 versus 46 and 46. This set
has only ten intents. It motivated checking retrieval on new questions.

## Packaged Linux search

We compared the same starting executable (`37f5bc326788`) with the default
Linux x86-64 executable from the wheel (`3b9b4660c8a5`). A new set of
four passes used the same internal 200 queries, a three-second gap after
each query, separate caches, eight results and up to three distinct URL
attempts. Each tool call had 15 seconds. The order was starting build,
package, package, starting build. The first selection was the primary
outcome. Both this test and the six-language test kept the original query
text, with no supplied language hint, keys or HTML engines.

| Queries counted | Starting build, runs 1 / 2 | Linux package, runs 1 / 2 |
|---|---:|---:|
| First historical pattern match, out of 200 | 114 / 115 | 142 / 140 |
| First selection passing the contextual audit, out of 200 | 88 / 89 | 119 / 118 |
| English, out of 100 | 53 / 54 | 66 / 64 |
| Spanish, out of 100 | 35 / 35 | 53 / 54 |
| Excluding news and versions, out of 170 | 80 / 82 | 101 / 100 |
| Selected candidate on a listed domain, out of 200 | 40 / 42 | 72 / 73 |
| Selected candidate on a read page on a listed domain | 12 / 12 | 28 / 28 |
| Empty result lists | 13 / 13 | 14 / 14 |
| Queries with at least one failed page read | 36 / 37 | 31 / 27 |
| Queries with degraded providers | 87 / 85 | 78 / 87 |

First selections improved by **15.0 percentage points** on average
(95% interval +8.25 to +22.25 points across 100 intents). There were
32 gains and three losses that repeated in both rounds. Five starting
queries and three packaged queries changed status between repetitions.
The improvement was concentrated in technical questions (20 to 34 of 52
in each round) and versions (5 and 4 to 16 and 16 of 16). For 14 queries
each, health went from 5 and 6 to 5 and 5, legal from 3 and 3 to 4 and 3,
and news from 3 and 3 to 2 and 2. Passing a rule for a version does not
verify currentness.

One interruption affected the first baseline run after 188 completed
rows. The original prefix was unchanged on resumption. It used a fresh
cache for the last 12, which are all software version queries. Holding
the same split in all four runs, the gain was +11.44 points in the first
188 and +70.83 points in the last 12. The second pair had no interruption
and gained +14.5 points overall. Excluding news and versions altogether
gave +11.47 points (95% interval +4.71 to +18.24). The two builds had
different gaps between repetitions. These checks cannot quantify all
provider or time effects.

| Any candidate among previews and saved pages, out of 200 | Starting build, runs 1 / 2 | Linux package, runs 1 / 2 |
|---|---:|---:|
| Eight search previews only | 47 / 47 | 63 / 63 |
| Up to one page attempt | 76 / 77 | 106 / 103 |
| Up to two | 89 / 88 | 121 / 120 |
| Up to three | 96 / 97 | 128 / 127 |

Across 200 queries the package completed 484 of 521 attempted reads
and 482 of 516. The baseline completed 479 of 525 and 478 of 525.
No search call failed outright. Median elapsed time per full query
was 2.22 and 2.17 seconds on the starting build, and 1.69 and 1.75 on
the package, excluding the gap between queries. Live timing depends
on remote responses.

### Blind relevance of all top-three previews

We retained every top-three position on the uninterrupted second pair,
including queries the pattern matcher missed. The
[`bench-search relevance` protocol](../tools/bench-search/README.md#blind-relevance-of-the-first-three-results)
was fixed before grading. This was a post hoc review of a development
set. The two builds returned 525 and 516 of 600 possible previews.
The packet held 750 distinct question, title and snippet combinations
(`ed71e09b9984`). A repeated card received the same grade each time.
Missing positions earned zero.

Each card had two independent model readings, masked to rank, build,
expected answer and URL field. Titles can reveal the source. Four blocks
of 125 paired DeepSeek with Sonnet, and two used separate Sonnet
sessions after two runs produced no sheet. One session accessed seven
ratings from a different block. We discarded that session's sheet and
used a fresh isolated review of all 125 cards in its block.
Grades matched on 667/750 cards, and the binary relevance decisions
matched on 680/750 (Cohen's κ 0.81). Most differences concerned the
boundary between a specifically targeted resource and a generic topic.

| What both readers found on the same card | Starting build | Linux package |
|---|---:|---:|
| Relevant positions including partial support, out of 600 | 173 (28.8%) | 225 (37.5%) |
| Relevant positions in Spanish, out of 300 | 51 | 84 |
| Relevant positions in English, out of 300 | 122 | 141 |
| Queries with at least one relevant preview, out of 200 | 106 | 138 |
| Queries with complete support in a single preview, out of 200 | 38 | 57 |
| Complete support in Spanish, out of 100 | 11 | 22 |
| Complete support in English, out of 100 | 27 | 35 |

The primary change in precision at three was +8.67 percentage points
(95% interval +4.50 to +13.00, 10,000 paired resamples of the 100
intents). An independent convolution of the empirical distribution gave
+4.67 to +13.00. The slight difference comes from the finite number of
Monte Carlo draws. Either
reader alone also measured a gain, from 37.2% to 44.3% and from
29.8% to 38.5%. The historical proxy counted a listed domain or at
least half the pattern groups. It gave 52.8% and 58.2%, including 183
and 164 returned positions respectively without joint relevance.

Complete support gained 21 queries and lost two (+9.5 points, 95%
interval +4.0 to +15.5). Much of that gain came from version questions.
Excluding news and versions, 35/170 became 40/170 and relevance went
from 154/510 to 191/510. As a sensitivity check on the whole sample,
withholding credit from empty snippets and documentation path labels
leaves 160 and 191 relevant positions out of 600. The complete-support
query counts stay at 38 and 57. None of these readings checked the
linked pages, the truth of a claim or whether it was still current.

### Blind check of packaged passages

We used the uninterrupted second pair and chose one language per intent
by hashing the question ID with seed 290. The sample contained 47 English
and 53 Spanish questions. The two builds provided 39 and 55 first
selections that passed the filter. Deduplicating identical question and
excerpt pairs left 69 cards. Reviews saw the question, excerpt and a
clipping indicator without a build name, rank, date of collection or
expected answer. The denominator remains 100 questions in both builds.

| Full support in the text shown, out of 100 | Starting build | Linux package |
|---|---:|---:|
| DeepSeek session A | 26 | 46 |
| DeepSeek session B | 24 | 43 |
| Both DeepSeek sessions | 24 | 43 |
| Sonnet, additional sensitivity check | 26 | 42 |
| All three sessions | 23 | 40 |

The two DeepSeek sessions gave the same grade on 65 of 69 cards.
With their agreement required for full support, 22 questions gained
support and three lost it. Of 85 questions outside news and software
versions, 24 and 35 had support under the same criterion. We added the
Sonnet review to check for shared model bias. It agreed on 60 of 69
grades with each of the other readers. Requiring all three readers
gave **20 gains and three losses**. These reviews used different sessions
of two model families. They can share errors and cannot confirm the truth
of the source. Recency, missing attribution and truncated instructions
were frequent reasons for partial support.

### Six-language development check

The six-language development panel gave the following counts in **both**
repetitions. It has only ten underlying questions. Several subjects
overlap the bilingual panel and one English query has identical wording.
We analyze these translations together and keep this comparison separate.

| First selection, out of 10 in each language | Starting build | Linux package |
|---|---:|---:|
| English | 7 | 7 |
| Spanish | 8 | 6 |
| French | 7 | 6 |
| German | 6 | 7 |
| Italian | 5 | 5 |
| Portuguese | 6 | 7 |

Overall, the first selection went from 39 to 38 of 60 queries. The change
was −1.67 percentage points (95% interval −6.67 to +3.33), with three
consistent gains and four consistent losses. The eight previews alone
contained a candidate in 27 versus 22 cases. When all available passages
after up to three page attempts counted, the figures were 42 versus 46.
The number of first selections on a read page from a listed source went
from seven to 14. None of the 240 searches returned an empty list.
This small development test gives no evidence that the first selection
improved across languages.

The second pair crossed midnight UTC on December 16–17, 2026. We used
`--allow-date-drift` explicitly to retain the 54 pairs with different
calendar dates. None of these queries has a freshness requirement.
The first pair ran on the same calendar date. Its counts and the identity
of the gains and losses were unchanged in the second pair.

Across the four bilingual and four six-language runs we checked all
1,040 result rows. Reconstructing the exact UTF-8 byte intervals from
the saved results and pages verified all 987 nonempty match windows
and 1,238 historical pattern spans. This checks traceability to the
recorded source text.

## First-search results on external questions

The first pilot used 40 questions in six languages from the
[MKQA dataset](https://github.com/apple-aiml-research/ml-mkqa/tree/f964fe1bac4d580cee3d4928572df1f676f8e656).
It exposed a gap between the development results and everyday questions.
The name appeared in the first three results for 34/240 queries with the
starting build and 31/240 with build `02c75c3f522a`. The interval for that
difference included zero. A separate control compared two identical copies
of the latter build on the first 20 pilot questions. They had the same
18 positive queries out of 120, with 16 empty result lists each. A single
control like this cannot rule out rate limits or time effects in other runs.

We fixed the next 100 questions and their answer entities before changing
language detection and the first query sent to Wikipedia and Wikidata for
questions about authorship, performers and similar roles. The two sets
share no answer entity IDs. The new comparison is against the **pilot's
second build**. Both executables were built on the host. The new one
(`3b2a67ac5dd9`) used the same search source as the packaged executable.

Each of the 600 pairs got one search per build, at most eight results, a
15-second timeout and no page reads. The collector waited three seconds
between calls. The shuffled schedule put each build first exactly 50 times
per language. An interruption between pairs after 387 completed pairs led
to a restart with fresh caches on both sides. A check of the prefix and
schedule found no omitted or repeated pair. The first three results contained
a matching name on 58 versus 88 queries before that cut and on 38 versus
52 afterwards.

| Language, 100 queries each | Name in top three, pilot | Name in top three, new | Both reviews found full support, pilot | Both reviews found full support, new |
|---|---:|---:|---:|---:|
| English | 33 | 40 | 18 | 24 |
| Spanish | 15 | 24 | 9 | 17 |
| French | 9 | 21 | 3 | 11 |
| German | 11 | 18 | 8 | 13 |
| Italian | 14 | 17 | 5 | 8 |
| Portuguese | 14 | 20 | 12 | 15 |
| **Total** | **96** | **140** | **55** | **88** |

The primary measure was a name in a title or snippet among the first three
results. It went from 16.0% to 23.3%, a change of **+7.33 percentage points**
(95% interval +3.83 to +11.33). There were 50 gains, six losses and no
matches to the unrelated control aliases. Empty lists fell from 116 to 89.
Neither build had a tool failure. There were warnings on 286 and 270
queries respectively. The new build returned about 9% more characters
across the top three, giving it more opportunities to mention an alias.

We also checked whether the first matching result actually supported
the requested relationship. Two independent sessions of the same Sonnet
model saw the question, returned title and snippet, and the matching
aliases. The build, position and result URL were hidden. Identical cards
shared a judgment. The reviewers gave the same grade to 141 of 158 cards.
Both found full support on 55/600 versus 88/600 queries, including 52
shared successes, 36 gains and three losses. The difference was **+5.50
points** (95% interval +2.33 to +9.17). The increase was concentrated in 13 questions. One question
lost ground and 86 had the same number of supported translations.
The denominator includes queries without any reviewable match.
This secondary check cannot detect answers phrased without the chosen
aliases or evidence on pages the searcher would need to open.

The intervals resample all six translations together for each of the
100 original questions. They condition on the captured replies and review
grades. Questions with one recognized entity and a usable alias in all six
languages are a restricted subset of information needs. Results here cannot
be generalized to arbitrary web searches.

An offline language check agreed with 462 and 595 of the 600 dataset
labels. Of the 258 queries eligible for focused attribution, 41 and 83
had a top-three mention. The two changes overlap in 102 queries, so their
effects cannot be separated from these measurements.

To select the same sample, follow the
[MKQA instructions](../tools/bench-search/README.md) with `--seed 290
--skip-intents 40 --intents 100 --pause-ms 3000`. The selection SHA-256
is `52315daa986196ac879a9199287a19952f77ba961cf17137981d85b2fd7be3c5`.
Use `--verify` to check a recording locally, `--diagnostics` for the
interruption and order breakdowns and `--review` to grade saved passages.

## What two pages add in one search

### English and Spanish internal suite

On 17 December 2026 UTC we measured the Linux package (`3b9b4660c8a5`)
on all 200 internal queries with a single call per query. We used the
[one-call collection protocol](../tools/bench-search/README.md#one-search-with-pages-included)
with `--inline-pages 2 --top-k 8 --fetch-tokens 4000 --seed 290
--interleave-langs --timeout 15 --pause 3 --record-providers`.
This is a diagnostic on a familiar question set. It uses no extra
`web_fetch` calls. We evaluated two views of each response, keeping the
previews fixed. The page view adds focused bodies only. The first
contextual preview has priority. Otherwise we take the first contextual
page passage. The agent's older stop rule is reported separately.

| Out of 100 queries per language | Preview candidate | Including pages | Full support in preview | Including pages |
|---|---:|---:|---:|---:|
| Spanish | 23 | 49 | 21 | 38 |
| English | 37 | 67 | 27 | 47 |
| **Both languages, out of 200** | **60** | **116** | **48** | **85** |

The 56 additional contextual candidates span 39 of 100 questions.
The increase was 28.0 percentage points (95% interval +20.5 to +36.0
from 10,000 resamples by question). The old selection rule chose a
contextual passage in 111 cases. We found a candidate in both previews
and pages for 39 queries, only in previews for 21, only in pages for 56
and in neither for 84. Omitting news and releases changes the counts
from 43 to 97 out of 170. This still leaves a large gap to 90% coverage.

`bench-search inline-review` produced 116 unique bounded excerpts.
We split them into two groups of 58 and gave each group to independent
DeepSeek and Sonnet sessions. The sessions saw only the question, excerpt
and clipping flag. They agreed on the grade for 104 excerpts. For
**85/200** queries both judged the first contextual passage fully
supportive, up from 48/200 with previews alone. The extra 37 cases
span 27 questions (+18.5 points, 95% interval +12.5 to +25.0). Excluding
news and releases, joint support rose from 34 to 70 out of 170. The
readers required explicit support for major qualifiers and accepted a
catalogue's newest entry within that catalogue. They could not verify
freshness or correctness. Truncation can hide a qualifier or attribution.

| Subject | Queries | Candidates with pages | Both readers found full support |
|---|---:|---:|---:|
| Technology | 52 | 34 | 22 |
| General facts | 32 | 27 | 25 |
| Science | 18 | 7 | 6 |
| Health | 14 | 5 | 3 |
| Legal and administration | 14 | 3 | 2 |
| Travel | 24 | 13 | 6 |
| Product | 16 | 8 | 6 |
| News | 14 | 3 | 1 |
| Software releases | 16 | 16 | 14 |

All 200 calls completed. Fourteen were empty and 130 carried warnings.
Seventeen returned no page, 38 returned one and 145 returned two.
One of 328 bodies was marked unfocused and excluded. An independent
check reproduced the counts from isolated preview and page views,
checked all 327 retained bodies against the estimated token budget and
reconstructed every masked excerpt from UTF-8 source offsets. The
discarded body's size is unknown for this capture. The collector now
records per-page token counts even for excluded bodies. Median call
time was 1.166 seconds, p95 was 2.828 seconds and median tool response
size was 12,107 bytes. These are totals for a call including pages.
Of the 38 replies with one page, 24 reported an unreadable page. All
three nonempty result lists without a page carried a no-page notice.
The compact response cannot distinguish every skipped URL from a failed
read. We saw no repeated final URL within a single reply.

We also checked whether generated source and title headers or Markdown
destinations contributed to the automatic score. Removing the headers
alone left 114 candidates. Removing only common link destinations, image
markup and bare web URLs left 115. Removing both left **113/200**, with
the same 49/100 for Spanish and 64/100 for English. Of the three lost
cases, one had received full support from both readers on the original
text. We did not re-grade the edited passages. This post hoc check leaves
the primary comparison intact. The packaged evaluator reproduces the
combined check under `inline_pages.without_page_metadata`. It recognized
1,265 headers on 197 pages, including 422 with section titles drawn
from the document. Retaining those section titles gave the same counts.

### Which providers contributed to these previews?

We re-ranked the stored inputs 27 times with `bench-replay`, omitting
one exact provider batch each time. The unmodified replay reproduced
all 200 original preview lists, including order and visible text, for
every comparison. The input manifest digest starts with `2e2937f19872`.
No DuckDuckGo or Bing batches appear. The figures below concern only
the 60 preview candidates. They cannot establish which pages a different
live request would have returned.

| Provider included | Queries with hits | Candidates without it | Gained by including it | Lost by including it |
|---|---:|---:|---:|---:|
| Wikipedia | 129 | 43 | 18 | 1 |
| Release catalogue | 16 | 45 | 15 | 0 |
| Mwmbl | 137 | 50 | 12 | 2 |
| OpenStreetMap | 2 | 58 | 2 | 0 |
| MDN | 13 | 59 | 1 | 0 |
| GitHub | 22 | 59 | 1 | 0 |
| Wikidata | 12 | 60 | 1 | 1 |
| Crossref | 7 | 61 | 0 | 1 |

The counts overlap. A provider can move another source out of the first
eight. A zero change can hide useful URLs, especially when an index
points to documentation whose answer is in the page body. Stack Exchange
was marked paced in all 53 scheduled cases, as was OpenAlex in 14.
These captures cannot estimate the benefit of either working service.
No claim about their current quotas follows from the status labels.

### Separate sample of 600 external queries

On 17 December 2026 UTC we used the packaged Linux default executable
(`3b9b4660c8a5`) on a further 100 MKQA questions in six languages.
There was no overlap in question IDs, answer entity IDs or normalized
queries with the preceding pilot and comparison. This is a separate
diagnostic. Language detection had already been studied on other MKQA
questions. See the [one-call protocol](../tools/bench-search/README.md)
and use `--seed 290 --skip-intents 140 --intents 100 --read-top 2
--pause-ms 3000`. The selection digest starts with `af690e90bc20`.

Each request asked for eight results and up to two pages in a single
`web_search`, with 4,000 tokens shared by pages and a 15-second timeout.
The server selects eligible URLs and focuses the page text on the
question. It also caps each page at about 1,800 tokens. We scored the
previews first, then checked the same reply for a page-body mention if
no preview matched. A qualifying body window includes at least eight
words with at least four outside the matched name. We excluded page
title and URL fields and three explicitly unfocused bodies.

| Queries with an expected name, out of 100 per language | First three previews | All eight previews | Including page text | Added by pages |
|---|---:|---:|---:|---:|
| English | 32 | 40 | 65 | 25 |
| Spanish | 15 | 17 | 32 | 15 |
| French | 13 | 17 | 40 | 23 |
| German | 11 | 14 | 27 | 13 |
| Italian | 10 | 11 | 28 | 17 |
| Portuguese | 8 | 10 | 22 | 12 |
| **Total out of 600** | **89** | **109** | **214** | **105** |

The additional 105 mentions spanned 52 of 100 intents, a gain of
**17.50 percentage points** (95% interval +13.17 to +22.17,
resampling intents with all six translations together). The first returned
page supplied 75 of the additional mentions. Wikipedia supplied 90 of
105. A control using unrelated aliases returned no preview matches and
one additional page match. Longer text offers more chances to find a
name even when the passage answers a different question.

An offline `--verify --diagnostics` check removed 2,660 generated source
and title headers from 447 of the 875 returned pages. Five header-like
sequences had extra separators. We left them intact to avoid deleting
prose. An independent check that removed those five as well covered
448 pages. In both checks the 105 additional mentions retained the same
first qualifying passages and matched aliases. The unrelated control
still matched one page. These checks use the saved, filtered body text
and cannot reconstruct omitted parts of the original page.

We then showed the first matching preview, or the first qualifying
body passage when all previews missed, to separate DeepSeek and
Sonnet sessions. The sessions received the question, matching labels
and text without ranks, URLs or the originating view. Agreement was
192/214 on the four grades. Both readers judged the requested relation
fully supported in **64/600** from previews and **106/600** with pages.
Only **42 of the 105 additional mentions** met this stricter criterion.
The gain spans 23 of the 100 questions and amounts to 7.00 percentage
points (95% interval +3.83 to +10.33, resampling questions). An independent
exact calculation over the empirical distribution gives +4.00 to +10.50.
In Spanish the counts were 11 and 19 out of 100. The first matching text
retains priority even when a later passage is clearer. These model ratings
measure support in that text. They cannot establish accuracy or currency.

We preserved both logs after an interruption following 290 complete
responses. Position 291 was in flight. Its request may have reached
the provider, so we used `--skip-interrupted` and resumed at 292 with a
fresh cache. We counted that Spanish position as zero in the denominator
of 600. The extra mention rate among the 599 observed calls was 17.53%.
The first segment added 54/290 and the second 51/309. The packaged
verifier and an independent checker reproduced the prefix and all
1,198 preview ranks, including controls, and checked 875 returned pages.

Among observed calls, 97 returned no results and 387 had a warning.
None failed at the tool level. Of the 599 responses, 107 had no page,
109 had one and 383 had two. Only 692 pages had an exact URL match to
one of the first two results. The server may skip, substitute or redirect
a URL. The full response took 1.379 seconds at the median and 3.452 at
the 95th percentile, excluding the gap between queries. The two views
share one call, so the latency penalty of requesting pages is unknown.

## What the optional DuckDuckGo batches changed

We also analyzed **archived** responses to the same 80 internal queries
(40 intents in English and Spanish) from two earlier collection sessions.
We kept the two sessions separate. The first consists of two disjoint
40-query files. The second allowed waiting for a provider slot. This
comparison did not make new requests to DuckDuckGo. Neither session
documents all the settings of the current single-attempt preset.

For each query we ranked the provider inputs twice using the same build
and default fusion settings, removing only the exact
`web_engines:duckduckgo` batch on one side. An independent reproduction
used the packaged executable and checked all eight ranks individually.
We reconstructed the lite preview, applied the version 4 audit to each
result and excluded page text. Only 29 of 80 queries in the first
session and 41 in the second had a nonempty DuckDuckGo batch. All other
queries remained in the denominator. The old records lack enough
diagnostics to assign missing batches to a particular cause.

| Out of 80, without then with DuckDuckGo | First session | Second session |
|---|---:|---:|
| Any contextual candidate in the first three results | 14 → 27 | 15 → 30 |
| Any contextual candidate in the first eight results | 18 → 37 | 18 → 39 |
| Candidate at the agent's first historical match | 17 → 35 | 17 → 37 |
| Any candidate on a listed domain among eight | 10 → 19 | 10 → 14 |
| Both reviewers found full support in the selected preview | 14 → 27 | 14 → 29 |
| Both found full support at the first historical match | 13 → 25 | 13 → 27 |

In the second session the first-eight criterion gained 22 queries and
lost one. The gain was +26.25 percentage points with a 95% interval
of +13.75 to +40 points from resampling intents. All 22 newly matching
passages appeared on URLs contributed only by DuckDuckGo. One previously
matching passage was displaced. Extra candidates did not necessarily
come from the expected publishers.

The blind check retained the historical match when it passed the
contextual test, otherwise the first alternative that passed within
eight previews. Identical question and passage pairs shared one grade.
Sonnet and DeepSeek agreed on 55 of 61 distinct items. In the second
session 15 queries gained unanimous full support and none lost it under
this selection rule. Keeping the original first choice instead yielded
15 gains and one loss. Truncated text, attribution and claims about
the latest release were common judgment calls.

These results describe the contribution of the available responses to a
fixed ranking. They cannot establish how waiting affects availability,
what other providers would have returned in a new run, or what an agent
would have found after reading the pages. The [provider replay
instructions](../tools/bench-search/README.md#replay-a-provider-comparison)
explain how to collect verifiable new runs. `bench-replay` also accepts
older bare batches with an explicit expected count. Those lack an original
view against which to check reconstruction.

## Offline regressions and package boundaries

The default executable passed the **54 common checks** and rejected
`extract --help`. The separately built social executable passed **71 checks**,
including those 54. The suite has 30 ranking replays, seven fixed-clock
searches, two MCP snapshots, six profiles, nine local workflows and 17 social
cases. The replay mean DCG@10 was 4.66108. The reference and the new binary
had identical normalized outputs. This protects the pinned behaviors and
does not measure recall on the open web.

A separate comparison of host and packaged social executables covered 137
cases, including local saved posts and media. All compared outputs matched.
The default Linux x86-64 wheel was installed in a fresh environment. The
base and optional social executables work independently of the evaluation
tools. The social package does not bundle voice or OCR models.

A Linux ARM64 build was checked under QEMU. Windows and macOS received
cross-compilation checks. Native system integration still requires those
platforms. The browser capture receiver was tested on loopback with an
emulated tab sender. A real user sharing a live social video is outside
that test.

Both PDF readers passed the seven BOE scenarios, including provenance.
The fast reader recovered 7,119 of 7,179 reference word five-grams summed
over those scenarios. The listing tests and direct PDF tests share some of
the same five source PDFs. This overlap and the small sample limit
generalization to other document layouts.

### Time and memory of the offline suites

To check the last change in isolation we used two consecutive Linux x86-64
packages built with the same manylinux 2.28 toolchain. The earlier hashes
start with `a9e4359a6aab` (base) and `3d608770bd45` (social), and the
later ones with `3b9b4660c8a5` and `3846ed08b989`. These are **different
baselines** from the original build used in the bilingual web comparison.

On four logical CPUs we ran one warm-up pair and 20 measured pairs per
configuration, alternating execution order. Each invocation used a fresh
home, no external network and only loopback fixtures. The base suite covered
54 ranking, search, contract and workflow cases. Social added 17 extraction
cases. All checked outputs were stable across the 20 repetitions and
matched between builds.

| Median per suite | Earlier base | Current base | Earlier social | Current social |
|---|---:|---:|---:|---:|
| Wall time (ms) | 665 | 655 | 1,317 | 1,164 |
| Time on CPU in child processes (ms) | 656 | 650 | 1,344 | 1,188 |
| Largest child peak RSS (KiB) | 28,064 | 28,144 | 29,392 | 29,300 |
| Executable size (bytes) | 27,883,536 | 27,901,712 | 29,008,592 | 29,022,672 |

The median of the individual paired wall-time ratios was 1.046 for base
and 0.971 for social. Running the current executable against itself gave
1.035 and 1.049, respectively. A shared host can produce differences of
this size even with identical code. A separate live collection used other
logical CPUs at the time. The first social self-comparison was interrupted
before a report was written and the entire offline control was repeated.
We draw no speed conclusion from these small timing differences. Peak RSS
describes the largest child of an offline suite. It cannot characterize
a long-running server, model inference, or a full live web crawl.

## Local social extraction

We compared the previous launcher with its Python worker against the
Linux Rust social package. With external networking disabled we ran
17 fixed cases through each executable 20 times in each mode. Each
invocation used a fresh home and included startup and any SQLite archive
creation. Serial runs alternated order. The concurrent test used eight
processes and balanced the block order. The table covers 260 successful
invocations per column and mode.

| Elapsed time in milliseconds | Python launcher | Rust package |
|---|---:|---:|
| Serial median | 185.52 | 38.18 |
| Serial 95th percentile | 200.53 | 48.14 |
| Eight concurrent, median | 149.11 | 48.60 |
| Eight concurrent, 95th percentile | 221.01 | 61.33 |

The ratio of serial medians was 4.86. At eight concurrent processes
it was 3.07. Across 1,360 invocations there were 1,040 expected
successes and 320 expected rejections. Normalized results and exit
codes matched. The old launcher added an extra diagnostic on rejection.
A separate `pirgano-eval bench-extract --large` test added a generated
case with 4,096 comments. It matched normalized results and exit codes
on all 1,440 invocations. Its timing protocol differs from the table.

These are mostly short inputs. The results describe local extraction on
one Linux machine. They exclude website latency, media decoding and
model inference. Use per-case timings and a repeated comparison of the
same binary to calibrate any performance limit on another host.

## Speech and OCR

The tests used temporary local workers and weights. The input labels and
commands are described in [the recognition guide](../crates/pirgano-eval/README.md#measure-local-speech-and-ocr).
Only aggregate measurements belong in this document.

With tinyasr in automatic language mode, the two runs returned the same
transcript rows and timing on 120 [FLEURS](https://huggingface.co/datasets/google/fleurs)
test clips, 20 per language. The combined word error rate was 186 edits
over 2,541 reference words (7.32%) in the five space-separated languages.
Japanese uses character error rate and is reported separately.

| Language | Unit | Edits | Reference units |
|---|---|---:|---:|
| Spanish | word | 19 | 479 |
| German | word | 32 | 450 |
| English | word | 41 | 440 |
| French | word | 59 | 624 |
| Portuguese | word | 35 | 548 |
| Japanese | character | 65 | 995 |

Read speech in this sample cannot predict accuracy on noisy video,
overlapping speakers or background music.

A single-character OCR check uses local contrast in both directions inside
the recognition region. The [synthetic controls](../crates/pirgano-eval/fixtures/ocr-controls.json)
exercise PP-OCRv6 Small with two sets of fonts and backgrounds.

| Controls | Number | Before | After |
|---|---:|---:|---:|
| Exact readings, upright or rotated | 92 | 68 | 68 |
| Any text on a negative image | 28 | 14 | 7 |
| Exact readings, small or faint text on a separate set | 120 | 81 | 81 |
| Any text on a negative image in the separate set | 40 | 17 | 5 |

No previously exact reading was lost on these controls. Two incorrect
readings of real text became empty. A ring can still look like the letter
O, and an isolated faint glyph may be missed. These tests use rendered
images and a small set of generated videos. They do not establish OCR
accuracy on user footage.

## Reproducing the checks

The [score tables and standalone Rust verifier](evaluation/0.2.3/README.md)
recalculate the main one-call results, first selections with separate
reads, top-three relevance and the 600 external search pairs offline.
The 2,060 rows reuse questions across builds and experiments. Their four
panels have 100, 10, 100 and 100 question groups respectively. The first
two share topics. Each comparison uses its own denominator.

The verifier computes empirical bootstrap percentiles by convolution.
The table below gives the exact 95% intervals in percentage points
alongside the estimates from 10,000 Monte Carlo draws.

| Change | Monte Carlo | Exact empirical distribution |
|---|---:|---:|
| One call, internal candidates | +20.50 to +36.00 | +20.50 to +35.50 |
| One call, internal full support | +12.50 to +25.00 | +12.50 to +25.00 |
| One call, external full support | +3.83 to +10.33 | +4.00 to +10.50 |
| Separate reads, internal first selection | +8.25 to +22.25 | +8.25 to +22.00 |
| Top-three relevance | +4.50 to +13.00 | +4.67 to +13.00 |

These tables contain flags, counts and model grades. They omit the
captured text, early pilots, separate passage-review samples, provider
batches, historical DuckDuckGo study and non-search benchmarks. The
offline verifier cannot re-grade passages or test a change to retrieval.
Use fresh captures for those tasks.

Use [the evaluation package instructions](../crates/pirgano-eval/README.md)
to build the tools, or use the unpacked Linux tools. Run the following in
an empty directory with the tools on PATH and absolute paths in `BASE`
and `SOCIAL`.

```sh
pirgano-eval check --bin "$BASE" --base-only --out base.json
pirgano-eval check --bin "$SOCIAL" --social --out social.json
bench-documents --project-root "$KIT" verify --bin "$BASE"
bench-documents --project-root "$KIT" boe-check --bin "$BASE"
```

These checks use local files and loopback. Keep full search captures, labelled
inputs, local archive databases and media out of shared artifacts. To compare
builds on live services, see [fixed-budget collection](../tools/bench-search/README.md)
and [paired comparisons](../crates/pirgano-eval/README.md#compare-live-keyless-searches).
Live queries reach outside providers. An exact numerical replay requires the
original captured replies.
