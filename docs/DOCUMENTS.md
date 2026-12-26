# Documents and change monitoring

Start with a known URL. These tools run without search providers, credentials or an LLM. Use the complete `pirgano` executable or build the smaller `pirgano-doc` separately. The examples below run from the project root.

## Discover a listing

```sh
url=https://www.boe.es/boe/dias/2026/09/29/
pirgano scrape "$url" --auto --limit 20
pirgano scrape "$url" --recipe examples/canarias/boe.toml
```

Discovery examines static HTML for one prominent repeated listing, tables, document links, JSON-LD and a same-origin next page. It reports links without downloading attachments. If possible it returns `recipe_toml` for repeating the listing extraction. Check the detected selector against a second page before scheduling it. Add document fields explicitly. A direct PDF input returns up to 20,000 characters in a PDF-enabled build.

The [BOE example](../examples/canarias/README.md) uses historical notices. It is a title filter with possible false matches and omissions. Check the official notice for deadlines, time zones, eligibility and corrections.

## Watch a listing

```sh
pirgano watch "$url" --recipe examples/canarias/boe.toml --key expediente --changes-only
```

A single poll prints one JSON object. Add `--interval 900` to poll every 15 minutes after each completed call. The example is a fixed historical date. For ongoing monitoring use a stable listing URL that changes over time. Do not start a fresh process for every request in a tight loop.

* The first complete scan reports all rows as added. Later scans report added, updated and removed identities. Updates carry both versions. Identity defaults to the PDF field. Choose a stable, unique key if links rotate.
* The state is in `watch.sqlite3` in the active cache directory. It contains extracted data and source URLs in plain text. Keep it private. Changing the URL, recipe, key or limits starts a new baseline. A concurrent writer cannot silently replace a newer snapshot.
* The listing is fetched every time. Linked PDFs are revalidated with ETag or Last-Modified where available. A 304 reuses prior fields. Without validators, Pírgano downloads the body and checks SHA-256 before parsing. A replacement at the same URL is detected when the server returns the new bytes. A direct PDF input is fetched on every poll.
* An incomplete scan, missing required capture, duplicate key or failed page leaves the previous snapshot intact. Increase `--pages` or `--limit` to cover the listing. An empty selector is treated as an error. A valid listing with zero rows matching the filter can remove all previous records. Commit of the snapshot precedes printing the response. This is a local polling tool, without a delivery queue.

## Recipe options

Put scalar options above the TOML tables. This example compares the amount on a listing against its PDF and checks repeated documents for one contract.

```toml
item = "article"
pdf = "document"
fast_pdf = true
provenance = true
text_tokens = 250
same = [["listed", "amount"]]
compare_by = "contract"

[fields]
contract = "h2"
listed = ".price"
document = "a.download@href"

[captures]
amount = 'Total: ([0-9.,]+)'
deadline = 'Deadline: ([0-9-]+)'

[types]
amount = "amount"
deadline = "date"
```

* `fast_pdf` tries lopdf page by page for up to 128 pages. Missing captures or undecodable text trigger the standard reader. Both read embedded text. Tables, columns and reading order can vary. PDF processing downloads up to four files per listing and reads two at once, deduplicating URLs and retaining row order.
* `_listing_provenance` and `_provenance` are JSON strings in the flat output. They include the URL, excerpt and, where available, selector or one-based PDF page. A pattern spanning two pages has no single page citation.
* You can set `provenance = true` without a PDF rule. Each listing field includes a SHA-256 digest of its extracted value. `_listing_sha256` hashes the compact JSON object of sorted listing fields. Presentation changes outside those fields leave this hash unchanged. Watch ignores the added provenance columns during change detection. Treat the underlying values, excerpts and digests as sensitive when the listing contains private information.
* `types` accepts `amount`, `currency` and `date`. Dates support ISO, day-first numbers and selected English and Spanish month names. Ambiguous numbers use grouping for a single separator followed by three digits. Values stay unchanged. Review `_invalid`, `_conflicts` and `_document_conflicts`. The latter compares typed fields across rows with the same `compare_by` value. Use a separate unique key for watching multiple documents per contract.
* `text_tokens` limits the excerpt per PDF. `output_tokens` limits the estimated compact JSON response to 100–2,000,000 tokens by dropping whole trailing rows and marking truncation. The estimate excludes protocol wrappers and depends on the tokenizer. Watch requires complete snapshots and accepts `changes_only` instead.
* Per-host request limits are shared by clones of a page reader. After HTTP 429 or 503, Pírgano slows down and recovers gradually. Scraping and watch make one attempt per request by default. Set `[fetch].scrape_retries` to 1 or 2 to repeat transient failures within the same quota. A long Retry-After returns an error instead of occupying a worker. Short-lived CLI invocations do not share cooldowns. See [profiles](PROFILES.md).

## Agent interfaces and optional builds

```sh
pirgano --profile auto mcp
pirgano --profile watch mcp
cargo build --release --locked -p pirgano-doc
target/release/pirgano-doc mcp
```

The auto profile exposes `web_auto` and POST `/v1/auto` with `url`, optional `pages` and `limit`. The watch profile exposes `web_watch` and POST `/v1/watch`. Supply `request` with the same fields as web_scrape plus optional sibling keys `key` and `changes_only`. One call performs one poll. Use a trusted local server and separate profiles for separate agents. The default lite tool list is unchanged.

Build `pirgano-doc` alone to omit search engines. It has scrape and watch CLI commands, and its stdio MCP offers web_auto and web_scrape. Its independent configuration uses defaults or an explicit TOML file, with private IPs blocked. Use `--no-default-features` for HTML CLI only, or add `--features pdf` or `--features mcp` to select capabilities. Building multiple workspace packages together may unify features. The last build overwrites the same target path.

The [local document extension](../extensions/documents/README.md) handles Office, feeds, sitemaps, ZIP and OCR. The [browser extension](../extensions/browser/README.md) is a separate Linux service for the full fetch command. Explicit profiles disable browser rendering. Neither extension runs by default. Keep untrusted document content separate from agent instructions.

A file that breaks its parser is one failed read. HTML nested deeper than 512 levels is flattened from there on: text, tables, lists and links below that depth can be lost.

Markdown tables are not aligned with spaces, so their size follows that of the page. Every row keeps its `th` and `td` cells, each under the column where the page shows it. A merged cell repeats its text in every row and column it covers, so "Closed" across Monday and Tuesday is under both. An empty cell stays empty. Some tables lose their shape, not their text:

* A table inside another one is written inside its cell and again as rows. Once that repeats more than eight times the page plus 1 MB, the remaining nested tables are only text in their cell. With a CSS selector, matches inside other matches stop repeating at the same point.
* With a CSS selector, a table that only places things on the page is written as paragraphs: one without `th` that has a single row or column, or other tables or headings inside.
* A merged text over 300 characters, without counting links or styles, is written once, and so is a title over 60 characters that fills a whole row. The other cells they cover are empty.
* A `colspan` over 1,000 counts as 1, and a `rowspan` ends with its `thead`, `tbody` or `tfoot`. Past 4 MB of repeated text in a page, the remaining cells count as not merged.
* What merged cells add, in memory, is at most eight times the page plus 1 MB. That includes their copies and the gaps in the rows they cover. A table that does not fit is written without merging. If only the texts do not fit, the other cells they cover are empty.

### Memory and time across concurrent reads

The executables share one process-wide pool of at most **four HTML child
processes**, reused for up to 50 pages or 30 seconds of idle time. Each HTML
exchange has a 20 second timeout covering both waiting for one of those four
global slots and the exchange itself, and a 64 MiB limit on the encoded reply.
Waiting for a fetch slot, downloading and decoding the reply in the parent fall
outside that timer. Set a deadline for the whole request if several pages or
retries must share one time budget.

Each fetcher shares `fetch.max_concurrency` slots (8 by default) across HTML
reads and other work. The HTML reader pool is shared by every fetcher in the
process; its four global slots are not multiplied by the number of fetchers,
requests or profiles served by that process. PDFs have a separate pool of two
readers per process. On Linux, when the system accepts the address space limits,
four HTML children at 1 GiB each and two PDF children at 512 MiB each bound
child address spaces to **5 GiB** for the whole process instead of 9 GiB per
fetcher. This sum describes child address spaces, not peak resident memory:
allow extra room for the parent, queued downloads, decoded results and other
processes. Idle HTML children can retain memory. Lower `fetch.max_concurrency`
and set a memory limit for the entire service when reading untrusted inputs.
Do not rely on child memory limits on macOS or Windows.

If a child cannot start, HTML parsing falls back to a thread in the parent.
The child memory, reply and time limits then disappear and cancelling a request
cannot interrupt that thread. Library callers that skip `init_process` also
parse in process.

### PDF limits

`pirgano` and `pirgano-doc` read each PDF in a short-lived child of the same executable, without the environment variables of the main process. The page reports which limit stopped it:

| Limit for each PDF | Value | Linux | macOS | Windows |
|---|---|---|---|---|
| Text returned | 16 MB | yes | yes | yes |
| Reading time | 20 s, or less if the request ends before | yes | yes | yes |
| Wait and reading together | 30 s | yes | yes | yes |
| PDFs read at once in the process | 2 | yes | yes | yes |
| Memory | 512 MB of address space | yes | **no** | **no** |
| Core dumps | none | yes | yes | not applicable |

* Closing the connection, cancelling the MCP call, reaching the deadline of `documents` or ending the process stops the child at once. When the input of `pirgano mcp` ends, pending calls have 5 more seconds to answer.
* On macOS and Windows a small PDF can take gigabytes for up to 20 seconds, twice at once. Set a memory limit for the whole service if it reads untrusted PDFs.
* On Linux, very large documents can need more than 512 MB. The 25 MB Intel architecture manual needs between 1 and 1.5 GB and is not read. It is also above the default `max_body_bytes` of 5 MB.
* If the system forbids new processes, the PDF is read in the main one with a warning. Only parser panics are contained there, and none of the limits above but the number of PDFs applies.
