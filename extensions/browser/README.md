# Pírgano browser renderer (optional)

A small local service that runs a page's JavaScript for Pírgano when the static fetch returns an empty
SPA shell. It implements the endpoint `pirgano-fetch` already calls through `playwright_url`. Nothing in
Pírgano starts it or enables it by default.

## Requirements

- **Linux** with unprivileged user namespaces and `unshare` from util-linux. There is no fallback: if
  the network namespace cannot be created, the service refuses to start. Containers usually block this
  (Docker's default seccomp profile does).
- A local Chromium installation and a Rust toolchain for the build.

```sh
cargo build --locked --release --manifest-path extensions/browser/rust/Cargo.toml
```

## Run

```sh
export PIRGANO_BROWSER_TOKEN="$(openssl rand -hex 24)"
export PIRGANO_BROWSER_ALLOW_ORIGINS="https://app.example.com,https://api.example.com"
extensions/browser/rust/target/release/pirgano-browser
```

In the environment that runs Pírgano (same token):

```sh
export PIRGANO_PLAYWRIGHT_URL="http://127.0.0.1:8765/render/$PIRGANO_BROWSER_TOKEN"
```

or in `config.toml`: `[fetch]` `playwright_url = "http://127.0.0.1:8765/render/<token>"`.

Pírgano disables proxying and redirects for renderer calls. Protect the endpoint token as a local secret.

| Variable | Default | Meaning |
|---|---|---|
| `PIRGANO_BROWSER_TOKEN` | none, required | Secret in the URL path. 16+ characters of `A-Za-z0-9_-`. |
| `PIRGANO_BROWSER_ALLOW_ORIGINS` | empty: refuse all | Comma-separated exact origins: `scheme://host[:port]`. No wildcards or paths. Non-ASCII names as punycode. |
| `PIRGANO_BROWSER_PORT` | `8765` | Port on `127.0.0.1`. The bind address cannot be changed. |
| `PIRGANO_BROWSER_CHROMIUM` | Local Chromium | Path to another Chromium binary. |

List **every** origin the page needs, including script CDNs and API hosts. An origin in the list can be
both a render target and a source of subresources. To find them, open the page in your own browser's
network panel.

## What the page can do

| | |
|---|---|
| Allowed | `GET` of the document, scripts, XHR and `fetch` to allowed origins |
| Stubbed | Stylesheets get an empty response, nothing is downloaded |
| Blocked | Every other method and resource type, redirects (even within one origin), a second navigation (JS, meta refresh, forms), popups, iframes, workers, service workers, WebSocket, WebRTC, downloads |

No cookies are sent or stored. The only request headers passed on are `Accept` and `Origin`; the
User-Agent is `pirgano-browser/1`. Each render uses a new browser. The service logs error class names,
never URLs or page content.

## How SSRF is prevented

Filtering requests inside a connected browser is not enough: Playwright does not route redirected
requests, and WebRTC, preconnect and similar features do not all pass through request interception.
DNS rebinding can also change the answer between a check and the browser's own lookup. So the browser
gets no network at all:

1. Chromium runs, with its own sandbox on, inside an empty network namespace
   ([launcher](rust/src/browser.rs)). It cannot reach the internet, the LAN or loopback.
2. Rust drives it over Chrome DevTools Protocol pipes. Each request the page makes is answered by the service or aborted.
3. The service checks the origin, resolves the name once, refuses it if **any** address is not public,
   and connects to that address. TLS still verifies the hostname. It ignores proxy variables and never
   follows redirects.

A private or loopback address is reachable only when the allowed origin **is that IP literal**
(`http://127.0.0.1:3000`). A name that resolves to a private address, `localhost` included, is refused.
Link-local addresses (cloud metadata) are always refused.

Serving only preloaded HTML with everything else blocked would be simpler, but an SPA shell needs its
scripts and data to render anything, so those are fetched under the same rules.

## Limits

| Limit | Value |
|---|---|
| Whole render | 8.5 s at most (the caller's `timeout_ms`, if lower); downloads stop up to 1.5 s earlier |
| One resource | 2 MiB |
| All downloads of one render | 5 MiB |
| Returned HTML | 2 MiB, larger renders fail |
| Requests per render | 50 |
| Concurrent renders | 2, then `503` |
| JS heap | 256 MiB (not total process memory) |

See the [renderer](rust/src/render.rs) and [server](rust/src/server.rs). A failed render returns a non-2xx
status and Pírgano keeps its static result.

## Assumptions to keep in mind

- **The output is untrusted web content.** A script can write any text into the page.
- **Loopback is not authentication.** Web pages and other local users can reach it, hence the token and
  the `Host`/`Origin` checks. Anyone who can read Pírgano's environment or config has the token.
- **An allowed origin is trusted with your network position.** Its scripts can send any `GET`, with data
  in the URL, to any allowed origin. Do not allow an intranet or admin origin next to public ones.
- **The namespace is not a VM.** A Chromium exploit that also escapes its sandbox runs as your user, and
  local Unix sockets are still reachable. Keep Chromium updated; for hostile sites use a separate user
  or machine. For a hard memory cap run it under `systemd-run --user -p MemoryMax=1G`.
- **DNS lookups** use the system resolver and its timeouts, not the render deadline.

## Compatibility notes

- Pírgano calls the renderer only when the static text is very short or marked as needing JS, and keeps
  the render only if it is longer. It never calls it with `--profile`.
- Pírgano's own SSRF guard runs first, so a loopback or LAN page reaches the renderer only if
  `allow_private_ips = true`. Keep that `false` outside local tests.
- The document is downloaded a second time. Subresources are not checked against `robots.txt` or
  Pírgano's per-domain rate limit.
- Pages that need `POST` (many GraphQL apps), cookies, custom request headers, workers, iframes or
  redirected assets will render partly or not at all. A JS redirect stops parsing at that point.
- System HTTP proxies are not supported for the service's downloads.

## Public document endpoint

The optional `documents` workflow uses `/document-render/<token>`, not the legacy
`/render/<token>` above. The new route has no fallback to legacy mode. Configure
`PIRGANO_DOCUMENT_RENDERER_URL=http://127.0.0.1:8765/document-render/<token>`
in the **Pírgano** process, or use `[fetch].document_renderer_url`. Keep the
endpoint secret; its value is not serialized by `pirgano config show`. The caller
must also set `allow_js: true` and pass the static robots, access and JS-shell checks.

For this route, supervise the renderer in its own Debian cgroup-v2 service with
explicit `MemoryMax` (at most 1.5 GiB), `TasksMax` (at most 256) and `CPUQuota`
(at most 200%). For example, an administrator could use a dedicated service
account with `MemoryMax=1G`, `TasksMax=128`, `CPUQuota=100%`, `PrivateTmp=yes`,
and `ProtectHome=yes`, with the browser and renderer deployed outside users'
home directories. Use a protected service environment for the token and an
exact list of public publisher/asset origins. The strict route refuses to render
if it cannot confirm the cgroup limits. A network namespace is not a VM; keep
Chromium patched and use a separate account without access to operator data.

The broker checks robots for the document **and** every downloaded script or API
resource, refuses redirects, pins only public DNS addresses, enforces port 80/443
and exact origin authorization, and paces downloads per host. A publisher that
sends an access denial or throttling response disables further requests to that
origin for the lifetime of the renderer. No cookies or credentials are passed.
Do not add private origins, challenge domains or alternative routes to get around
access policies. A render can be incomplete because a resource is blocked, takes
too long, or depends on a method/resource type the renderer does not permit. The
service may request the document again under the same identifiable Pírgano agent;
it does not do so on a static access failure. Legacy endpoints retain their
separate semantics and should not be used by this workflow.

## Tests

Run the native suite from the repository root.

```sh
cargo test --locked --manifest-path extensions/browser/rust/Cargo.toml
```

For the real Chromium check, run
`cargo test --locked --manifest-path extensions/browser/rust/Cargo.toml --test render -- --ignored`.
This requires Linux user and network namespaces and a local Chromium executable.
It verifies that the allowed script runs and a second origin receives no requests.
To validate the strict route from the Pírgano CLI down to real Chromium, run the
following inside a temporary user scope. The additional network namespace has
only loopback and no default route; the two addresses are local fixture aliases
inside that namespace, never external requests. The Pírgano and broker subprocesses
drop the setup capabilities, and Chromium runs in its own sandbox and nested
network namespace. The fixture checks that the allowed script generates citable
text while a robots-denied script and an unapproved origin receive zero requests.

```sh
export PIRGANO_BIN="$PWD/target/release/pirgano"
export PIRGANO_BROWSER_BIN="$PWD/extensions/browser/rust/target/release/pirgano-browser"
export PIRGANO_BROWSER_CHROMIUM=/absolute/path/to/chromium-or-debian-headless-shell
systemd-run --user --scope -p MemoryMax=1G -p TasksMax=128 -p CPUQuota=100% \
  unshare --user --map-current-user --net --keep-caps sh -ec '
    ip link set lo up
    ip address add 93.184.215.14/32 dev lo
    ip address add 93.184.215.15/32 dev lo
    exec python3 extensions/browser/tests/public_document_offline.py
  '
```

This also works with a workspace-only Debian Chromium runtime. On Debian 13
amd64 we used `chromium-headless-shell` 156.0.8078.149 and its runtime closure,
checking each `.deb` byte count and SHA-256 from the authenticated APT indexes
before `dpkg-deb -x`. The wrapper set `LD_LIBRARY_PATH` to the extracted library
paths for the executable only. The original host browser could not load GLib,
NSS/NSPR, ATK, Cairo, Pango and other UI/runtime libraries; no system packages or
sandbox flags were changed. The strict replay executed the allowed script and
captured an authored fixture passage in 2.64 s of renderer time, not an external
page latency estimate.

The earlier Playwright implementation is under `tests/reference` for comparison.
