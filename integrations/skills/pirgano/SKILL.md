---
name: pirgano
description: Search the web and read web pages with the local `pirgano` command (open web index, Wikipedia, Wikidata, OpenStreetMap, news, Q&A, papers). Use when you need current information, sources, documentation, facts about a place, or the text of a URL.
---

# Pírgano: web search and page reading

`pirgano` is a local command. It needs no browser and no API of the agent's provider.

## Search

```bash
pirgano search "your query" --max-results 8
```

Prints numbered results: title, URL, sources and a snippet. Pick the ones worth reading.

- A category sharpens the sources: `--category general` (default), `news`, `tech`, `academic`,
  `travel`, `places`.
- A specific place: `--category places --lat 41.40 --lon 2.17`, with the name in the local
  language ("Sagrada Família Barcelona"). Results then carry website, opening hours and phone.
- Fresh news: `--category news --freshness week`.
- Several phrasings at once: `pirgano search "query one" "query two"`.
- Machine-readable output: add `--json`.

## Read a page

```bash
pirgano fetch https://example.com/page --max-tokens 3000
```

Prints the page as clean Markdown (HTML, PDF, Wikipedia). On long pages add
`--query "what you need"` to keep the relevant parts.

## What is available

```bash
pirgano config
```

Lists the sources that are on, the ones that are off and how to enable them. If `ourrs` is off,
general web results are thin: tell the user to run `pirgano setup` (free key).
