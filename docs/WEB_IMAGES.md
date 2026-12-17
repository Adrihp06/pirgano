# Web image engines (`web_images`)

An optional source for the existing image search. It is independent of the web
engines add-on and **off by default**. Enable it with `pirgano config enable
web_images` (or `[providers.web_images] enabled = true`, or
`PIRGANO_ENABLE_WEB_IMAGES=1`); `pirgano config disable web_images` turns it off.
It is compiled behind the `web-images` Cargo feature, which is in the default
features; `--no-default-features` leaves it out.

The pool contains three engines, in the configurable `engines` order (default):

1. `bing` — Bing Images
2. `yandex` — Yandex Images
3. `duckduckgo` — DuckDuckGo Images

Request the pool with `--source web_images` (or `"sources": ["web_images"]`), or
one engine only with `--source bing`, `--source yandex` or `--source duckduckgo`
(no fallback for a single engine). When enabled and no source is named, the pool
joins the default image sources, never with `commercial_only`.

Each search tries at most one attempt per engine, in order, inside one overall
deadline. It stops at the first answer: hits, or a genuine empty result from an
engine that can say "no results". An engine that is suspended, blocked, poisoned,
errored or timed out, or whose results are all filtered out, gives way to the
next one. `provider_stats` lists one entry per
engine tried; each hit says which engine served it (`source`).

With `rotate = true`, the starting engine alternates between searches and falls
back the same way. The position is persisted in the cache store so separate CLI
processes rotate too. With the default `rotate = false`, the pool always starts
at the first listed engine.

Every web image hit is a link to a third-party page with **unknown rights**
(license code `unknown`, `commercial_ok` false, attribution required, naming the
page host). Thumbnails from the engines themselves are not returned. By default
each candidate is downloaded through the guarded fetcher and checked for a real
JPEG, PNG or WebP format, dimensions and aspect ratio; `verify = false`
(`--no-verify`) skips that check and returns the engine's own data, while decoy
and block detection still run.

Yandex suits landmarks and local-language names better than small shops under a
romanised name. Use `--subject` / `subject` to require the exact subject name in
title, alt or decoded URL: Yandex drops non-matching hits (falling back to the
next engine if none remain), while Bing and DuckDuckGo keep all hits, set
`name_match`, and rank matching hits first.

## Set the market for the country you run in

Bing Images answers differently by market. Set `[providers.web_images] market`
to the market of the **network the requests leave from**, not the country of the
place being searched. The default is `en-US`. `PIRGANO_WEB_IMAGES_MARKET` wins
over the config file, so one binary image can run in several countries with
different environment values.

```toml
[providers.web_images]
enabled = true
market = "es-ES"
```

```sh
PIRGANO_WEB_IMAGES_MARKET=es-ES pirgano images "nara" --source bing
```

| Country | Market |
|---|---|
| Spain | `es-ES` |
| United States | `en-US` |
| France | `fr-FR` |
| Japan | `ja-JP` |
| United Kingdom | `en-GB` |
| Mexico | `es-MX` |

The value must be `language-REGION` (for example `en-US` or `es-ES`); an invalid
value is a config/startup error, never a silent fallback. There is no automatic
country detection or IP lookup service: the operator sets it. `pirgano config`
and `pirgano config show` display the effective value, and a failed `bing` entry
in `provider_stats` names the market used. One Bing request is sent per search;
Pírgano does not retry with another market.

### Symptom and check

A mismatched market can show up as `poisoned` status, unrelated pictures or
empty pages. To check, run the same popular query with two markets and compare
the results. A matching market is a first thing to try, not a guarantee.

Observed on 2026-12-17 from a consumer connection in Spain: `"nara"` returned
unrelated logos with `en-US` and correct photos with `es-ES`; `"Roque Nublo Gran
Canaria"` was correct with `es-ES`; less common queries (`"Mentoan Nara"`,
`"Kinkaku-ji Kyoto"`) still failed with `es-ES`. This is one network on one day;
the cause is not established, and some networks get correct results with `en-US`
even outside the United States. Keep a value that works for your deployment.

## What happens on failure

- **Strikes.** An unrelated answer (relevance mismatch) or a 200 page without
  result items is a strike, not an immediate suspension. Three strikes in a row
  suspend the engine for 5 minutes; a later block escalates to 30 minutes, then
  2 hours, and a good answer resets the streak. The same-image-set-for-a-clearly-
  different-query check suspends at once, as do 403, 429, 503, redirects and
  oversized pages. That check ignores pages whose top results name the query, so
  searching one place under two names is safe.
- **Suspensions are per engine and persisted** in the cache store; a suspended
  engine is skipped (with remaining seconds in its stat) and the pool moves to
  the next engine.
- **`filtered`** is not a block or a strike: every result was dropped because of
  its name (Yandex), its address, or the download check. The stat says which, and
  the pool tries the next engine.
- **Verification** drops candidates that are not JPEG/PNG/WebP, under 300x200,
  over 12 megapixels, wider than 3:1 or taller than 1:2.2. It is skipped with
  `verify = false`; decoy and block detection still run. Bing then reports no
  dimensions, so `min_width` and `min_height` drop its hits.
- **Caching.** Only answers where every source tried was `ok` are cached.
