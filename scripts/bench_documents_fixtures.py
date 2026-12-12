"""Fixture loader and importer for scripts/bench_documents.py.

The fixtures are verbatim public BOE artifacts copied from a report directory.
This module uses the standard library only and never writes to the source.
"""
from __future__ import annotations

import argparse
import hashlib
import html
import json
import re
import sys
import tomllib
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROJECT_ROOT = HERE.parent
DEFAULT_FIXTURES = HERE / "bench_documents_fixtures"
RECIPE_PATH = PROJECT_ROOT / "examples" / "canarias" / "boe.toml"
FIELDS = ("expediente", "valor_estimado_eur", "plazo")
SCHEMA = 1

DOCUMENT_SOURCES = (
    {"id": "31534", "date": "2026-09-29", "listing": "list-2026-09-29"},
    {"id": "31537", "date": "2026-09-29", "listing": "list-2026-09-29"},
    {"id": "33965", "date": "2026-10-19", "listing": None},
    {"id": "34244", "date": "2026-10-21", "listing": "list-2026-10-21"},
    {"id": "35459", "date": "2026-10-30", "listing": None},
)
LISTING_SOURCES = (
    {"name": "list-2026-09-29", "source": "boe29", "file": "boe29.html",
     "url": "/boe/dias/2026/09/29/", "documents": ("31534", "31537")},
    {"name": "list-2026-10-21", "source": "boe21", "file": "boe21.html",
     "url": "/boe/dias/2026/10/21/", "documents": ("34244",)},
)
SOURCE_NOTE = (
    "Public BOE notices published in September and October 2026. The two "
    "listing pages are complete daily indexes; the notice HTML pages are the "
    "official text used for expected values and coverage reference."
)
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link",
        "meta", "param", "source", "track", "wbr"}


class FixtureError(ValueError):
    pass


class _ElementText(HTMLParser):
    def __init__(self, target_id: str):
        super().__init__(convert_charrefs=True)
        self.target_id = target_id
        self.stack: list[str] = []
        self.depth = 0
        self.parts: list[str] = []
        self.done = False

    def handle_starttag(self, tag, attrs):
        if self.done:
            return
        if tag in VOID:
            return
        self.stack.append(tag)
        if not self.depth and dict(attrs).get("id") == self.target_id:
            self.depth = len(self.stack)

    def handle_startendtag(self, tag, attrs):
        pass

    def handle_endtag(self, tag):
        if self.done:
            return
        if self.depth and len(self.stack) == self.depth and self.stack[-1] == tag:
            self.depth = 0
            self.done = True
            self.stack.pop()
            return
        if tag in self.stack:
            while self.stack and self.stack[-1] != tag:
                self.stack.pop()
            if self.stack:
                self.stack.pop()

    def handle_data(self, data):
        if self.depth and not self.done:
            self.parts.append(data)


def collapse(text: str) -> str:
    return " ".join(text.split())


def body_text(page: str, target_id: str = "textoxslt") -> str:
    parser = _ElementText(target_id)
    parser.feed(page)
    text = collapse(" ".join(parser.parts))
    if not text:
        raise FixtureError(f"missing #{target_id} text")
    return text


def _strip_tags(fragment: str) -> str:
    return collapse(html.unescape(re.sub(r"<[^>]+>", " ", fragment)))


def document_title(page: str) -> str:
    match = re.search(r'<(?P<tag>[a-z0-9]+)[^>]*class="[^"]*documento-tit[^"]*"'
                      r'[^>]*>(?P<body>.*?)</(?P=tag)>', page, re.S | re.I)
    if not match:
        raise FixtureError("missing documento-tit")
    title = _strip_tags(match.group("body"))
    if not title:
        raise FixtureError("empty documento-tit")
    return title


def listing_title(page: str, pdf_name: str) -> str:
    for item in re.split(r'<li[^>]*class="[^"]*dispo[^"]*"', page)[1:]:
        if pdf_name not in item:
            continue
        match = re.search(r"<p[^>]*>(.*?)</p>", item, re.S)
        if match:
            title = _strip_tags(match.group(1))
            if title:
                return title
    raise FixtureError(f"listing row not found for {pdf_name}")


def recipe_captures() -> dict[str, str]:
    data = tomllib.loads(RECIPE_PATH.read_text())
    captures = data.get("captures")
    if not isinstance(captures, dict) or not captures:
        raise FixtureError(f"no captures in {RECIPE_PATH}")
    return captures


def extract_fields(text: str) -> dict[str, str]:
    values = {}
    for key, pattern in recipe_captures().items():
        match = re.search(pattern, text)
        if not match:
            raise FixtureError(f"capture {key!r} does not match reference text")
        values[key] = match.group(1) if match.groups() else match.group(0)
    missing = [field for field in FIELDS if field not in values]
    if missing:
        raise FixtureError(f"reference misses fields: {missing}")
    return values


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def _json_bytes(data) -> bytes:
    return (json.dumps(data, ensure_ascii=False, indent=2, sort_keys=False) + "\n").encode()


def import_report(report_dir: Path, fixtures_dir: Path) -> int:
    report_dir = report_dir.resolve()
    fixtures_dir = fixtures_dir.resolve()
    if not report_dir.is_dir():
        raise FixtureError(f"report directory not found: {report_dir}")
    if fixtures_dir == report_dir or report_dir in fixtures_dir.parents:
        raise FixtureError("fixtures directory cannot be inside the report directory")
    fixtures_dir.mkdir(parents=True, exist_ok=True)
    payloads: dict[str, bytes] = {}
    listings = []
    for source in LISTING_SOURCES:
        path = report_dir / source["source"]
        if not path.is_file():
            raise FixtureError(f"missing listing: {path}")
        data = path.read_bytes()
        payloads[source["file"]] = data
        page = data.decode("utf-8")
        listings.append({
            "name": source["name"],
            "file": source["file"],
            "url": source["url"],
            "documents": list(source["documents"]),
            "rows_total": len(re.split(r'<li[^>]*class="[^"]*dispo[^"]*"', page)) - 1,
        })
    documents = []
    for source in DOCUMENT_SOURCES:
        doc_id, date = source["id"], source["date"]
        pdf_name = f"BOE-B-2026-{doc_id}.pdf"
        pdf_path = report_dir / f"{doc_id}.pdf"
        page_path = report_dir / f"{doc_id}.html"
        if not pdf_path.is_file() or not page_path.is_file():
            raise FixtureError(f"missing {doc_id}.pdf or {doc_id}.html in {report_dir}")
        page = page_path.read_text(errors="replace")
        title = document_title(page)
        text = body_text(page)
        fields = extract_fields(f"{title} {text}")
        if source["listing"]:
            listing = next(item for item in LISTING_SOURCES if item["name"] == source["listing"])
            listing_page = (report_dir / listing["source"]).read_text(errors="replace")
            listed = listing_title(listing_page, pdf_name)
            if listed != title:
                raise FixtureError(f"listing title differs from notice title for {doc_id}")
        payloads[pdf_name] = pdf_path.read_bytes()
        documents.append({
            "id": doc_id,
            "date": date,
            "pdf": pdf_name,
            "title": title,
            "fields": fields,
            "body_text": text,
        })
    reference = {
        "schema": SCHEMA,
        "source": SOURCE_NOTE,
        "recipe": str(RECIPE_PATH.relative_to(PROJECT_ROOT)),
        "recipe_sha256": sha256_file(RECIPE_PATH),
        "documents": documents,
        "listings": listings,
    }
    reference_bytes = _json_bytes(reference)
    (fixtures_dir / "reference.json").write_bytes(reference_bytes)
    files = {}
    for name in sorted(payloads):
        target = fixtures_dir / name
        target.write_bytes(payloads[name])
        data = payloads[name]
        files[name] = {"bytes": len(data), "sha256": sha256_bytes(data)}
    files["reference.json"] = {
        "bytes": len(reference_bytes),
        "sha256": sha256_bytes(reference_bytes),
    }
    manifest = {
        "schema": SCHEMA,
        "source": SOURCE_NOTE,
        "files": files,
    }
    (fixtures_dir / "manifest.json").write_bytes(_json_bytes(manifest))
    print(f"imported {len(documents)} documents and {len(listings)} listings into {fixtures_dir}")
    return 0


@dataclass(frozen=True)
class Doc:
    id: str
    date: str
    pdf: str
    title: str
    body_text: str
    fields: dict


@dataclass(frozen=True)
class Listing:
    name: str
    file: str
    url: str
    documents: tuple[str, ...]


@dataclass(frozen=True)
class Scenario:
    name: str
    kind: str
    path: str
    documents: tuple[str, ...]
    expect_title: bool

    def url(self, base: str) -> str:
        return base + self.path


@dataclass
class Fixtures:
    root: Path
    docs: dict[str, Doc]
    listings: list[Listing]
    scenarios: list[Scenario]
    reference: dict
    manifest: dict
    recipe_sha256: str


def _pdf_path(doc: Doc) -> str:
    return f"/boe/dias/{doc.date.replace('-', '/')}/pdfs/{doc.pdf}"


def load_fixtures(root: Path | str = DEFAULT_FIXTURES, verify: bool = True) -> Fixtures:
    root = Path(root).resolve()
    manifest_path = root / "manifest.json"
    reference_path = root / "reference.json"
    if not manifest_path.is_file() or not reference_path.is_file():
        raise FixtureError(f"missing manifest.json or reference.json in {root}")
    manifest = json.loads(manifest_path.read_text())
    if manifest.get("schema") != SCHEMA:
        raise FixtureError(f"unsupported manifest schema: {manifest.get('schema')}")
    files = manifest.get("files") or {}
    if verify:
        for name, meta in files.items():
            path = root / name
            if not path.is_file():
                raise FixtureError(f"missing fixture file: {path}")
            data = path.read_bytes()
            if len(data) != meta.get("bytes"):
                raise FixtureError(f"size mismatch for {name}")
            if sha256_bytes(data) != meta.get("sha256"):
                raise FixtureError(f"sha256 mismatch for {name}")
    reference_bytes = reference_path.read_bytes()
    reference_meta = files.get("reference.json")
    if verify and reference_meta and sha256_bytes(reference_bytes) != reference_meta.get("sha256"):
        raise FixtureError("sha256 mismatch for reference.json")
    reference = json.loads(reference_bytes)
    if reference.get("schema") != SCHEMA:
        raise FixtureError(f"unsupported reference schema: {reference.get('schema')}")
    docs = {}
    for item in reference.get("documents") or []:
        required = {"id", "date", "pdf", "title", "fields", "body_text"}
        if not required <= item.keys():
            raise FixtureError(f"reference document lacks keys: {sorted(required - item.keys())}")
        if any(field not in item["fields"] for field in FIELDS):
            raise FixtureError(f"reference document {item['id']} lacks fields")
        docs[item["id"]] = Doc(item["id"], item["date"], item["pdf"], item["title"],
                               item["body_text"], item["fields"])
    if len(docs) != len(DOCUMENT_SOURCES):
        raise FixtureError("reference document count does not match fixture set")
    listings = []
    for item in reference.get("listings") or []:
        known = tuple(doc_id for doc_id in item["documents"] if doc_id in docs)
        if len(known) != len(item["documents"]):
            raise FixtureError(f"listing {item['name']} refers to unknown documents")
        listings.append(Listing(item["name"], item["file"], item["url"], known))
    if not listings:
        raise FixtureError("reference contains no listings")
    scenarios = [
        Scenario(item.name, "listing", item.url, item.documents, True)
        for item in listings
    ]
    for doc in docs.values():
        scenarios.append(Scenario(f"pdf-{doc.id}", "pdf", _pdf_path(doc), (doc.id,), False))
    recipe_sha256 = sha256_file(RECIPE_PATH)
    if reference.get("recipe_sha256") and reference["recipe_sha256"] != recipe_sha256:
        raise FixtureError("reference recipe sha256 does not match examples/canarias/boe.toml")
    return Fixtures(root, docs, listings, scenarios, reference, manifest, recipe_sha256)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures", type=Path, default=DEFAULT_FIXTURES)
    parser.add_argument("--import-report", type=Path,
                        help="copy fixtures from a report directory")
    parser.add_argument("--check", action="store_true", help="verify and describe the fixtures")
    args = parser.parse_args(argv)
    try:
        if args.import_report:
            return import_report(args.import_report, args.fixtures)
        fixtures = load_fixtures(args.fixtures)
        print(f"{len(fixtures.docs)} documents, {len(fixtures.listings)} listings, "
              f"{len(fixtures.scenarios)} scenarios in {fixtures.root}")
        for scenario in fixtures.scenarios:
            print(f"  {scenario.name:<22} {scenario.kind:<7} {scenario.path}")
        return 0
    except FixtureError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
