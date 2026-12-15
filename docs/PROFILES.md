# Independent profiles

Use one installation with separate processes for separate jobs. Selecting a profile explicitly opts into its modules. Without `--profile`, Pírgano uses the existing configuration and MCP lite/full modes.

| Profile | MCP tools | CLI |
|---|---|---|
| `web` | `web_search` | `search` |
| `pdf` | `web_fetch`, `web_scrape` | `fetch`, `scrape` |
| `fetch` | `web_fetch` | `fetch` |
| `scrape` | `web_scrape` | `scrape` |
| `auto` | `web_auto` | `scrape --auto` |
| `watch` | `web_watch` | `watch` |
| `map` | `web_map` | `map` |

```sh
pirgano --profile web search "island microgrid projects" --json
pirgano --profile pdf scrape https://www.boe.es/boe/dias/2026/10/30/ --recipe examples/canarias/boe.toml
pirgano --profile pdf config
```

For two different agents, put the relevant entry from [mcp.json](../examples/profiles/mcp.json) in each agent's MCP settings. For one agent with both sets of tools, use both entries. The names must differ. If Pírgano is outside the agent's PATH, use the absolute command shown by `pirgano --profile NAME config`. Each command starts a separate stdio process. There is no global active profile.

The built-in web profile enables HTML search engines and social keyword fallback. Profiles loaded from a TOML file must opt in separately with `social_fallback = true` under `[providers.web_engines]`. Profiles with the same cache root share only the per-platform request lock and cooldown for social requests. It does not construct the full federated search engine's other providers, geocoder, image engine or page reader. MCP takes `query` and optional `category`, `providers`, `allow_domains`, `deny_domains`, `exclude_providers`, `lang`, `max_results` and `time_budget_ms`. In 0.2.1, explicitly select the experimental providers `people`, `pages` or `discussions` with exactly one host in `allow_domains` for indexed searches on a particular site. See [social search](../README.md#search-social-sites) for explicit site selection and indexed fallback. Use `providers: ["social"]` for YouTube, TikTok, Instagram and Reddit. Use `providers: ["social_local"]` alone to search the current profile’s saved results offline. The [direct social profile](../examples/profiles/social.toml) disables every secondary search engine and keeps a separate index. Search profiles return snippets. Use a separate fetch call for pages. The PDF profile reads known URLs including HTML and PDFs. It does not initialize search providers. It is not a MIME-type sandbox. For structured output see the [BOE example](../examples/canarias/README.md).

## Short document batches

For a site that allows a listing and two documents in quick succession, start the dedicated [tenders profile](../examples/profiles/tenders.toml).

```sh
pirgano --profile tenders --config examples/profiles/tenders.toml mcp
```

In `[fetch]`, `per_domain_rps = 2` replenishes one request every 500 ms. The optional positive integer `per_domain_burst = 3` stores up to three requests after idle time. Omit it to keep the existing capacity equal to the rate. Use a burst of 1 for evenly spaced requests. A burst can exceed the nominal rate in a single second. Check the site's limits before enabling it.

The profile exposes only `web_scrape`. In a mixed profile, ordinary fetch and scrape requests share the same limiter per Fetcher, including the www alias. Search engines have their own limits. Robots requests are separate. Each process starts with fresh capacity, so use one long-lived MCP server for repeated batches against the same site.

## Custom combinations

Choose a unique name per project. Use lowercase ASCII letters, digits, underscores and hyphens, up to 48 characters.

```sh
pirgano --profile catalog --config examples/profiles/catalog.toml config
pirgano --profile catalog --config examples/profiles/catalog.toml mcp
```

Or save a TOML file in the OS config folder under `profiles/NAME.toml` (Linux defaults to `~/.config/pirgano/profiles/NAME.toml`). Select it with `pirgano --profile NAME mcp`. Always supply the profile flag. Use the same flag with CLI and HTTP. Built-in names also accept a profile file.

```toml
[profile]
modules = ["web", "fetch"]

[providers.web_engines]
fanout = 1

[fetch]
per_domain_rps = 1
```

The supported module names are `web`, `fetch`, `scrape`, `auto`, `watch` and `map`. See [document tools](DOCUMENTS.md). A profile uses built-in defaults plus its own file. It ignores the ordinary config, provider secrets, PIRGANO_CONFIG, PIRGANO_CACHE_DIR and ambient add-on switches. Profiles are keyless, respect robots for scrape and fetch, disallow private network targets, and disable the optional browser renderer. Optional Cargo features still need to be compiled in. A missing required feature, invalid module or disabled command is an error. Use the regular CLI for setup, installation, provider configuration, research and full MCP.

Each profile appends `profiles/NAME` to the default cache root or its own `[general].cache_dir`. Reusing the same name and root shares storage, even with two different configuration files. The scrape command uses in-memory storage. Separate processes have independent pacing counters. Coordinate aggregate traffic when accessing the same site.

For HTTP use distinct addresses, for example in two terminals:

```sh
pirgano --profile pdf serve --bind 127.0.0.1:8090
pirgano --profile web serve --bind 127.0.0.1:8091
```

Each server has `/health`, `/mcp` and only the POST routes for enabled modules (`/v1/search`, `/v1/fetch`, `/v1/scrape`, `/v1/auto`, `/v1/watch`, `/v1/map`). The API uses the regular request objects. Combined search and page reading, fetch reranking and `--full` are unavailable with profiles. Profiles limit the running service's capabilities. They are not authentication or OS-level isolation.
