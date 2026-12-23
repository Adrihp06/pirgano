# Independent Places follow-up

This supplements the [original pilot](README.md). The five inputs have a name,
locality, language, and two facets; none have a preloaded URL, index, or source
registry. Four requests carry exact publisher host allowlists. Kilmartin is the
no-allowlist control: public catalog leads can be shown, but not visited. Builds
used the public APIs only, not a browser, impersonation, AI, or credentials.

The first independent run (debug, prior PR head) found one useful partial body
out of five within 3 s, and no quote with a concrete fact. Its selected UK museum
page was a news listing; its only useful result was the Madrid museum's contact
page, with useful transport/location details in the body but not in the quote.

A diagnostic release pass after adding Wikidata `P856` leads, stable-page
ranking, and stricter document policies found additional candidates. Wanlockhead
and Dunblane timed out, the Castillo and other encyclopedia URLs could not pass
robots, and a 2.968 s hit on La Neomudéjar's home page quoted an Ecuador program;
that did **not** establish a Madrid fact. This led to the early approved-host
read and locality anchor test in `12ca679`.

## Final release observations

One call per case from an initialized MCP process with a fresh cache and a
3,000 ms budget, paced at least 3.2 s apart. To avoid revisiting inaccessible
Wikipedia sources after the diagnostic pass, the last run omitted the
`en.wikipedia.org` and `es.wikipedia.org` hosts from the original allowlists.
All rows are therefore observations with a **narrower** scope, not a controlled
paired performance benchmark. None used a cached search or document body.

| Entity / locality | Final ms | Internally ready ms | Discovery / HTTP+robots / extraction ms | Evidence |
|---|---:|---:|---:|---|
| Museum of Lead Mining / Wanlockhead | 786 | 748 | 631 / 730 / 16 | [Museum site](https://www.leadminingmuseum.co.uk/) with locally anchored temporary closure and site-improvement information. |
| Leighton Library / Dunblane | 817 | 815 | 627 / 801 / 12 | [Library site](https://leightonlibrary.org.uk/) with the collection's origins and a dated visiting schedule under a Dunblane heading. Links/output marked truncated. |
| Castillo de Zafra / Campillo de Dueñas | 1,003 | — | 1,001 / — / — | Catalog leads only; no authorized document selected. |
| La Neomudéjar / Madrid | 3,002 | — | 1,001 / deadline / — | Document deadline, no evidence. |
| Kilmartin Museum / Kilmartin | 525 | — | 524 / — / — | Publisher and other leads found, no publisher authorized to read. |

**2/5** delivered a concrete, locally attributed citation within three seconds;
**0/5** established a complete ficha. Discovery and document reads ran in
parallel for the two successes, so phase times are not additive. The body
cutoff and declared schedule date still matter; verify current visits at the
publisher. Do not retry policy-denied sites or treat a timely empty response as
a useful result. Broader coverage remains dependent on reliable candidate sources,
explicit access scope, and publisher latency.

Separately, the strict Chromium fixture passed using Debian 13 Chromium 156,
verified APT packages extracted in the workspace, a bounded user cgroup, and a
network namespace with no external route. It received one allowed script, no
robots-denied resource request, no request to the unapproved origin, and a
citable passage authored by the fixture. The original host failure was missing
shared libraries, not a reason to disable the sandbox. See the
[browser fixture instructions](../../extensions/browser/README.md#tests).
