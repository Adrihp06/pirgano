# Places pilot: time to useful evidence

This pilot is about three specific entities, not a general Places accuracy or
latency benchmark. See the [five-entity follow-up](independent-followup.md) for
measurements without preloaded URLs or registry entries, and the [zero-start
follow-up](zero-start-followup.md) for typed map facts and the contact replay.
The [locality verification follow-up](locality-verification-followup.md) records
the stricter evidence gate. The [context and country replay](locality-context-replay.md)
tracks 103 offline scenarios. The [permission replay](permissions-replay.md)
adds 25 synthetic controls for reusable grants, source attribution and country conflicts.
See the [public Places replay](public-replay.md) for per-URL HTTP results and
11 offline controls with the optional [public configuration](public.toml).
The [selection replay](selection-replay.md) measures ranking and follow-up without explicit facets.
The [adaptive replay](adaptive-replay.md) separates policy checks, HTTP reads,
visible fields, internal links and verified quotes.
The [budget replay](budget-replay.md) separates index deadlines, body reads, historical leads and citations.
The [topic replay](topic-replay.md) evaluates dedicated profiles, incidental mentions, dates and quantities.
The [complementary source replay](complement-replay.md) measures slot reuse after robots failures and extraction of full dates.
The [title discovery replay](title-replay.md) compares the same eight queries with and without a public article prefix.
The [table replay](table-replay.md) separates navigation through ambiguous titles from scoped table rows and verified evidence.
The [public time budget comparison](clock-replay.md) measures the default and optional extended workflows.
The [passage and signal comparison](verification-replay.md) counts places with a passage that answers a requested facet, and false citations.
Positive means a source contains evidence about the named
entity, not just an HTTP 200, a preview, or similar words. No AI writing, browser
rendering, paid search, proxy changes or TravelRuter changes were involved.

## Reproduce selectively

Build an isolated executable on Debian 13 as described in
[Public documents](../../docs/PUBLIC_DOCUMENTS.md). Use a new `PIRGANO_CACHE_DIR`,
then run individual requests with `--config examples/places-documents/pilot.toml`.
The canonical benchmark inputs are the three JSON files in this directory. They
limit automatic reads to identified publishers and use four evidence facets.
`Aves` is **Estádio do Clube Desportivo das Aves, Vila das Aves**; a result about
birds, the club without venue evidence, or another football club does not count.

Opt into the reviewed URL registry with independent alternatives as follows;
removing the per-request allowlist lets the matching registry supply each place's
own exact publisher list. This does **not** make an unknown place discoverable
without source coverage, and **Wikipedia is not presented as an official source**.

```sh
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); d.pop("publisher_hosts",None); d.update(search_web=False,max_documents=1); print(json.dumps(d))' \
  examples/places-documents/aves-portugal.json | target/release/pirgano \
  --config examples/places-documents/config-with-alternatives.toml documents
```

The `search_web: false` variant measures a curated registry alone. Remove that
setting to allow concurrent discovery from the public index. If a publisher
returns an access restriction, stop rather than repeatedly running that case.

## Observed in one Debian run, December 2026

Times in ms. `First` is an internally ready candidate excerpt, not a streamed
answer; `Final` is wall time including startup. RSS is Linux `wait4` max RSS in
KiB for the process. One sample per row; these are neither percentile estimates
nor an SLA. The first run used the same workflow before the final excerpt
selection adjustment. The second started with the search cache already populated
where eligible, but the client reported misses because these searches produced no
eligible indexed results. The HTTP responses were also not served from cache.
Process-local cache behavior was checked separately against a loopback fixture
with explicit public cache headers, including policy checks and a warm hit.

| Place | Cold search / first / final | Repeat search / first / final | Known URL: HTTP / extract / first / final | Known URL RSS |
|---|---:|---:|---:|---:|
| Estádio das Aves | 1,583 / — / 1,606 | 316 / — / 339 | 547 / 26 / 573 / 595 | 26,464 |
| Úbeda | 767 / 371 / 811 | 261 / 382 / 405 | 223 / 43 / 267 / 289 | 26,624 |
| Peña Bajenza | 559 / — / 578 | 316 / — / 337 | 626 / 29 / 656 / 678 | 26,412 |

- **Aves**: two public-index hits, neither an admitted document for the stadium.
  The independently supplied [Portuguese venue article](https://pt.wikipedia.org/wiki/Est%C3%A1dio_do_Clube_Desportivo_das_Aves)
  identifies the venue and discusses its inauguration and capacity. This is
  secondary, not confirmation of current practical details; access, tickets and
  what visitors can see remain unverified. An early birdwatching control is not a
  result for this place and is excluded from all measurements above.
- **Úbeda**: the verified operator-registry entry for [Turespaña](https://www.spain.info/es/destino/ubeda/)
  returned history of the Renaissance city, named sights including Plaza Vázquez
  de Molina and the Capilla de El Salvador, and local transport information. It
  does not verify each monument's current schedule. The body/link output can still
  be marked truncated. The otherwise empty searchable shortlist was not the source
  of this result; the registry was.
- **Peña Bajenza**: zero public-index hits, and a La Rioja publisher index denied
  access in a separate attempt; it was not retried. The independently supplied
  [Islallana article](https://es.wikipedia.org/wiki/Islallana) mentions the peña in
  the context of a local pilgrimage and the surrounding landscape. Its village
  history does not count as history of the rock. Access, safety and route details
  remain unverified. This is a lead with citable context, not a complete record.

## Final registry-only run, one long-lived release MCP process

These calls used name and locality, no input URLs, the reviewed alternative
registry, and no external search. A warm repeat was allowed only after a normal
public response. They are still individual observations, not percentiles.

| Place | First / final (ms), first call | First / final (ms), same-process repeat | HTTP/robots first → repeat | Extraction first → repeat | Document cache |
|---|---:|---:|---:|---:|---|
| Estádio das Aves | 370 / 387 | 255 / 256 | 343 → 232 | 26 → 22 | miss → miss |
| Úbeda | 2,333 / 2,334 | 77 / 79 | 2,301 → 45 | 31 → 31 | miss → miss |
| Peña Bajenza | 366 / 367 | 252 / 253 | 342 → 228 | 22 → 23 | miss → miss |

Peak RSS was 32,204 KiB for the shared process; it cannot be attributed to an
individual request. Repeat timings include a warm process, robots and eligible
HTTP connection reuse, **not** proven document cache hits. With a reviewed
registry, 3/3 returned manually useful context in ≤3 s. Only Úbeda had an official
source; Aves and Peña remained partial and are not complete fichas.

**Name/locality with official sources configured:** 1/3 useful in ≤3 s (Úbeda),
not 3/3. Without the registry there was no admitted useful search result in this
sample. **Known URLs:** 3/3 supplied some useful evidence in ≤3 s, but only one
used an official publisher, and Aves/Peña remain partial. Do not mix these
denominators. The two missing automatic results are a source-coverage problem,
not work a faster renderer would fix.

The original incident traces established zero accepted candidates for Aves, a
policy-stopped `301` for Úbeda and an insufficient `200` for Peña Bajenza. They
provide no comparable per-place wall times or stored bodies; the pilot does not
claim a paired speedup over them. Offline tests demonstrate the specific deltas:
recorded `301`/`Location` without following, policy stops distinct from empty
extraction, and bounded, source-attributed evidence separated from the snippet.
