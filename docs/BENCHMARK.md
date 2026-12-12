# Agent benchmark

How fast, and how well, does a search tool put useful evidence in front of an agent?
`scripts/bench_agents.py` compares Pírgano (`pirgano mcp`, light) with
[free-search-mcp](https://github.com/sweetcornna/free-search-mcp) 1.0.1 over MCP stdio without provider credentials. Python standard library only.

No results are published here: run it and read the limits below first.

## Run it

```bash
cargo build --release
python3 scripts/bench_agents_test.py                               # offline tests
python3 scripts/bench_agents.py --bin target/release/pirgano --smoke # 2 live queries
python3 scripts/bench_agents.py --bin target/release/pirgano         # all 200
```

| Option | Meaning |
|---|---|
| `--engines pirgano,free-search` | the first one is the baseline of the paired comparison |
| `--limit 40` / `--lang es` / `--seed` | seeded sample (all languages of an intent stay together) / one language |
| `--out DIR --resume` | continue an interrupted run |
| `--report DIR` | score a finished run again, without network |
| `--top-k 8 --fetches 3 --fetch-tokens 3000` | the agent's budget |
| `--pause 2 --timeout 60` | seconds between queries / per tool call |
| `--multilingual` | 10 shared intents in English, Spanish, Italian, French, German and Portuguese |
| `--web-engines` | enable optional web engines for this Pírgano process only |

A run directory holds `meta.json` (versions, settings, query set hash), `rows.jsonl` (every result,
fetched text and error), `summary.json` and `summary.md`. The default is
`<temp dir>/bench-runs/<time>`; pass `--out` to keep it somewhere durable.

Each run uses a temporary home and empty provider caches. Pírgano runs with
`PIRGANO_KEYLESS=1`. The harness passes only selected environment variables to the servers.
It preserves the uv package cache for `uvx free-search-mcp@1.0.1`. Use `--free-search`
to supply a local executable. Run each configuration in a separate directory.

```bash
python3 scripts/bench_agents.py --multilingual --fetches 1 --timeout 12 --pause .6 --out /tmp/pirgano-base
python3 scripts/bench_agents.py --multilingual --fetches 1 --timeout 12 --pause .6 --web-engines --engines pirgano --out /tmp/pirgano-web
```

The multilingual suite in `scripts/bench_agents_languages.py` sends the original text
without a language hint. It is a small development set used while tuning language detection.
Each language has only ten examples. Use a held-out sample before generalizing.

## Queries

`scripts/bench_agents_queries.py`: 100 intents, each in English and Spanish (200 queries): tech,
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

## Place page discovery

Use a JSONL sample compatible with `bench_places_speed.py`, including `category` and
optionally `all_names`. The sample is external. Each command runs one local MCP server
with a temporary profile. Use fresh output filenames.

```bash
python3 scripts/bench_places_quality.py --sample sample150.jsonl --bin /path/to/old/pirgano --web-engines --out old.jsonl
python3 scripts/bench_places_quality.py --sample sample150.jsonl --bin target/release/pirgano --web-engines --typed --out new.jsonl
python3 scripts/bench_places_quality.py --sample sample150.jsonl --engines free-search --out free.jsonl
python3 scripts/bench_places_quality.py --sample sample150.jsonl --report --out new.jsonl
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

For a paced run, pass `--batch --interval 0` to the Pírgano benchmark. Keep the same
sample, type hints, result count and web options for both runs. The client submits
one request at a time. Queue time counts towards call latency and the client timeout.
The server owns the spacing. The interactive baseline below uses a 1.55 s minimum
between starts. Compare both coverage and elapsed time.

```bash
python3 scripts/bench_places_quality.py --sample sample150.jsonl --web-engines --typed --out interactive.jsonl
python3 scripts/bench_places_quality.py --sample sample150.jsonl --web-engines --typed --batch --interval 0 --out batch.jsonl
```

Use recorded provider batches with `pirgano replay` to isolate ranking changes from
network variation. Replay includes each hit's `place` field, when present. Count
nearby contact records separately from raw occurrences. Verify examples for the same
business and town before treating a phone number or website as useful.
