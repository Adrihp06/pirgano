#!/usr/bin/env -S python3 -I
"""Read local Office files, ZIP archives, feeds, sitemaps and scans as JSON.

Optional Pirgano extension. Standard library only; OCR calls tesseract and poppler
when they are installed. Nothing here opens a network connection.
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import gzip
import io
import json
import os
import posixpath
import re
import resource
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
import zlib
from xml.parsers import expat

SCHEMA = 1
MIB = 1024 * 1024
MAX_CENTRAL_DIRECTORY = 8 * MIB
MAX_XML_DEPTH = 200
MAX_TOOL_FILE = 256 * MIB
ATOM = "{http://www.w3.org/2005/Atom}"


class Failure(Exception):
    exit_code = 1

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


class Usage(Failure):
    exit_code = 2


class MissingTool(Failure):
    exit_code = 3


class Limit(Failure):
    exit_code = 4

    def __init__(self, message: str):
        super().__init__("limit_exceeded", message)


class ToolFailed(Failure):
    exit_code = 5


# --- input files -------------------------------------------------------------

def open_input(path: str, args) -> io.BufferedReader:
    """Open a local regular file. With --root, never leave it or follow a link."""
    if re.match(r"[A-Za-z][A-Za-z0-9+.-]+://", path):
        raise Failure("path_denied", "only local file paths are accepted")
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC  # NONBLOCK: a FIFO must not hang
    try:
        if args.root is None:
            fd = os.open(path, flags)
        else:
            fd = open_beneath(args.root, path, flags)
    except (OSError, ValueError) as exc:
        reason = getattr(exc, "strerror", None) or str(exc)
        raise Failure("path_denied", f"cannot open {path!r}: {reason}") from None
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode):
        os.close(fd)
        raise Failure("path_denied", "input is not a regular file")
    if info.st_size > args.max_input_bytes:
        os.close(fd)
        raise Limit(f"input is larger than {args.max_input_bytes} bytes")
    return os.fdopen(fd, "rb")


def open_beneath(root: str, path: str, flags: int) -> int:
    real_root = os.path.realpath(root)
    parts = path.split("/")
    if ".." in parts:
        raise Failure("path_denied", "'..' is not allowed with --root")
    if os.path.isabs(path):
        for base in (real_root, os.path.abspath(root)):
            prefix = base.rstrip("/") + "/"
            if path.startswith(prefix):
                parts = path[len(prefix):].split("/")
                break
        else:
            raise Failure("path_denied", "path is outside --root")
    parts = [p for p in parts if p not in ("", ".")]
    if not parts:
        raise Failure("path_denied", "path does not name a file")
    current = os.open(real_root, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        for part in parts[:-1]:
            step = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=current)
            os.close(current)
            current = step
        return os.open(parts[-1], flags | os.O_NOFOLLOW, dir_fd=current)
    finally:
        os.close(current)


def read_all(path: str, args) -> bytes:
    with open_input(path, args) as handle:
        data = handle.read(args.max_input_bytes + 1)
    if len(data) > args.max_input_bytes:
        raise Limit(f"input is larger than {args.max_input_bytes} bytes")
    return data


# --- zip ---------------------------------------------------------------------

def unsafe_name(name: str) -> bool:
    return (
        name.startswith("/")
        or "\\" in name
        or "\0" in name
        or ".." in name.split("/")
        or re.match(r"[A-Za-z]:", name) is not None
    )


class Archive:
    """A ZIP read in memory. Members are never written to disk."""

    def __init__(self, handle, args):
        self.args = args
        self.spent = 0
        try:
            # Bound the central directory before zipfile builds an object per entry.
            # _EndRecData is what ZipFile itself uses, so both see the same record.
            record = zipfile._EndRecData(handle)
            if record is None:
                raise Failure("invalid_archive", "not a ZIP archive")
            if (record[zipfile._ECD_SIZE] > MAX_CENTRAL_DIRECTORY
                    or record[zipfile._ECD_ENTRIES_TOTAL] > args.max_entries):
                raise Limit("ZIP central directory has too many entries")
            handle.seek(0)
            self.zip = zipfile.ZipFile(handle)
        except (zipfile.BadZipFile, OSError, ValueError, NotImplementedError) as exc:
            raise Failure("invalid_archive", f"unreadable ZIP: {exc}") from None
        self.entries = self.zip.infolist()
        if len(self.entries) > args.max_entries:
            raise Limit(f"ZIP has more than {args.max_entries} entries")
        self.by_name: dict[str, list[zipfile.ZipInfo]] = {}
        for info in self.entries:
            self.by_name.setdefault(info.orig_filename, []).append(info)

    def has(self, name: str) -> bool:
        return name in self.by_name

    def read(self, name: str) -> bytes:
        found = self.by_name.get(name, [])
        if not found:
            raise Failure("not_found", f"no archive member named {name!r}")
        if len(found) > 1:
            raise Failure("invalid_archive", f"ambiguous: several members named {name!r}")
        info, args = found[0], self.args
        if info.flag_bits & 1:
            raise Failure("unsupported_format", f"member {name!r} is encrypted")
        # bz2 and lzma in zipfile can expand without bound from a single read.
        if info.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED):
            raise Failure("unsupported_format", f"member {name!r}: only stored and deflate")
        cap = min(args.max_member_bytes, args.max_total_bytes - self.spent)
        if info.file_size > cap:
            raise Limit(f"member {name!r} exceeds the decompression budget")
        if info.file_size > MIB and info.file_size > args.max_ratio * max(info.compress_size, 1):
            raise Limit(f"member {name!r} exceeds the {args.max_ratio}:1 compression ratio")
        out = bytearray()
        try:
            with self.zip.open(info) as stream:
                while chunk := stream.read(65536):
                    out += chunk
                    if len(out) > cap:
                        raise Limit(f"member {name!r} exceeds the decompression budget")
        except (zipfile.BadZipFile, zlib.error, EOFError, OSError,
                NotImplementedError, RuntimeError, ValueError) as exc:
            raise Failure("invalid_archive", f"cannot read {name!r}: {exc}") from None
        self.spent += len(out)
        return bytes(out)


def zip_list(archive: Archive):
    entries, unsafe, duplicates = [], 0, 0
    for info in archive.entries:
        name = info.orig_filename
        flags = []
        if unsafe_name(name):
            flags.append("unsafe_path")
            unsafe += 1
        if len(archive.by_name[name]) > 1:
            flags.append("duplicate")
            duplicates += 1
        if stat.S_ISLNK(info.external_attr >> 16):
            flags.append("symlink")
        if info.flag_bits & 1:
            flags.append("encrypted")
        entries.append({"name": name, "size": info.file_size,
                        "compressed_size": info.compress_size,
                        "directory": info.is_dir(), "flags": flags})
    warnings = []
    if unsafe:
        warnings.append(f"{unsafe} entries have unsafe paths; do not extract them")
    if duplicates:
        warnings.append(f"{duplicates} entries share a name with another")
    return {"entries": entries}, warnings


def zip_read(archive: Archive, member: str, max_chars: int):
    data = archive.read(member)
    try:
        text = data.decode("utf-8-sig")
        if "\0" in text:
            raise UnicodeError
    except UnicodeError:
        limit = max_chars // 4 * 3
        result = {"name": member, "size": len(data), "encoding": "base64",
                  "content": base64.b64encode(data[:limit]).decode("ascii")}
        return result, len(data) > limit
    result = {"name": member, "size": len(data), "encoding": "utf-8",
              "content": text[:max_chars]}
    return result, len(text) > max_chars


# --- xml ---------------------------------------------------------------------

def parse_xml(data: bytes, max_elements: int) -> ET.Element:
    """Parse without DTDs, so there are no entities to expand or fetch."""
    builder = ET.TreeBuilder()
    parser = expat.ParserCreate(namespace_separator="}")
    parser.buffer_text = True
    depth = count = 0

    def qualify(name):
        return "{" + name if "}" in name else name

    def start(tag, attributes):
        nonlocal depth, count
        depth += 1
        count += 1 + len(attributes) // 8
        if depth > MAX_XML_DEPTH:
            raise Limit(f"XML is nested deeper than {MAX_XML_DEPTH}")
        if count > max_elements:
            raise Limit(f"XML has more than {max_elements} elements")
        builder.start(qualify(tag), {qualify(k): v for k, v in attributes.items()})

    def end(tag):
        nonlocal depth
        depth -= 1
        builder.end(qualify(tag))

    def forbid(*_):
        raise Failure("unsafe_xml", "XML with a DOCTYPE or entity declaration is rejected")

    parser.StartElementHandler = start
    parser.EndElementHandler = end
    parser.CharacterDataHandler = builder.data
    parser.StartDoctypeDeclHandler = forbid
    parser.EntityDeclHandler = forbid
    try:
        parser.Parse(data, True)
    except (expat.ExpatError, ValueError, LookupError) as exc:
        raise Failure("invalid_xml", f"malformed XML: {exc}") from None
    return builder.close()


def local(element: ET.Element) -> str:
    return element.tag.rsplit("}", 1)[-1]


def attribute(element: ET.Element, name: str, default=None):
    """Attribute by local name, preferring the unqualified one."""
    if name in element.attrib:
        return element.attrib[name]
    for key, value in element.attrib.items():
        if key.rsplit("}", 1)[-1] == name:
            return value
    return default


def relation_id(element: ET.Element):
    for key, value in element.attrib.items():
        if key.endswith("/relationships}id"):
            return value
    return None


def iterate(element: ET.Element, name: str):
    return (e for e in element.iter() if local(e) == name)


# --- office ------------------------------------------------------------------

def inline_text(element: ET.Element, trim: bool = True) -> str:
    out: list[str] = []

    def walk(node):
        name = local(node)
        # Fallback repeats Choice; *Pr holds formatting (including tab stops).
        if name in ("Fallback", "delText", "instrText", "rPh") or name.endswith("Pr"):
            return
        if name == "fld" and attribute(node, "type") == "slidenum":
            return
        if name == "t":
            out.append(node.text or "")
        elif name == "tab":
            out.append("\t")
        elif name in ("br", "cr"):
            out.append("\n")
        elif name == "noBreakHyphen":
            out.append("-")
        if name == "p" and node is not element and out:
            out.append("\n")
        for child in node:
            walk(child)

    walk(element)
    text = "".join(out)
    return text.strip() if trim else text


def blocks(element: ET.Element) -> list:
    """Paragraphs and tables in document order (WordprocessingML or DrawingML)."""
    found: list = []

    def walk(node):
        for child in node:
            name = local(child)
            if name == "Fallback" or name.endswith("Pr"):
                continue
            if name == "p":
                if text := inline_text(child):
                    found.append({"type": "paragraph", "text": text})
            elif name == "tbl":
                rows = [[inline_text(cell) for cell in row if local(cell) == "tc"]
                        for row in iterate(child, "tr")]
                found.append({"type": "table", "rows": rows})
            else:
                walk(child)

    walk(element)
    return found


class Package:
    def __init__(self, archive: Archive):
        self.archive = archive
        self.elements = 0

    def xml(self, part: str) -> ET.Element:
        root = parse_xml(self.archive.read(part), self.archive.args.max_elements - self.elements)
        self.elements += sum(1 for _ in root.iter())
        return root

    def relations(self, part: str) -> dict:
        """Relationship id -> (type suffix, part name). External targets are dropped."""
        directory, base = posixpath.split(part)
        name = posixpath.join(directory, "_rels", base + ".rels")
        if not self.archive.has(name):
            return {}
        found = {}
        for rel in iterate(self.xml(name), "Relationship"):
            target = rel.get("Target", "")
            if rel.get("TargetMode") == "External" or not target:
                continue
            if target.startswith("/"):
                target = posixpath.normpath(target.lstrip("/"))
            else:
                target = posixpath.normpath(posixpath.join(directory, target))
            if not unsafe_name(target):
                found[rel.get("Id")] = (rel.get("Type", "").rsplit("/", 1)[-1], target)
        return found

    def properties(self) -> dict:
        if not self.archive.has("docProps/core.xml"):
            return {}
        wanted = {"title", "subject", "creator", "description", "created", "modified"}
        return {local(e): e.text.strip() for e in self.xml("docProps/core.xml")
                if local(e) in wanted and e.text and e.text.strip()}


def read_docx(package: Package, part: str, root: ET.Element):
    data = {"blocks": blocks(root), "headers": [], "footers": [], "footnotes": [],
            "endnotes": [], "comments": []}
    plural = {"header": "headers", "footer": "footers", "footnotes": "footnotes",
              "endnotes": "endnotes", "comments": "comments"}
    for kind, target in sorted(package.relations(part).values()):
        if kind not in plural or not package.archive.has(target):
            continue
        extra = package.xml(target)
        if kind in ("header", "footer"):
            data[plural[kind]] += blocks(extra)
        else:
            for note in extra:
                if attribute(note, "type") is None:  # skip separator pseudo-notes
                    data[plural[kind]] += blocks(note)
    return data, []


BUILTIN_DATE_FORMATS = {14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 47}


def date_styles(package: Package, target: str | None) -> set[int]:
    if target is None or not package.archive.has(target):
        return set()
    styles = package.xml(target)
    custom = {}
    for fmt in iterate(styles, "numFmt"):
        code = re.sub(r'"[^"]*"|\\.|_.|\*.', "", fmt.get("formatCode", "")).lower()
        if "[h" in code or "[m" in code or "[s" in code:
            continue  # elapsed time is a duration, not a date
        custom[fmt.get("numFmtId")] = re.search(r"[ymdhs]", re.sub(r"\[[^]]*\]", "", code))
    found = set()
    for group in iterate(styles, "cellXfs"):
        for index, xf in enumerate(e for e in group if local(e) == "xf"):
            number = xf.get("numFmtId", "0")
            if custom.get(number) or (number.isdigit() and int(number) in BUILTIN_DATE_FORMATS
                                      and number not in custom):
                found.add(index)
    return found


def excel_date(raw: str, date1904: bool) -> str | None:
    try:
        serial = float(raw)
        base = dt.datetime(1904, 1, 1) if date1904 else dt.datetime(1899, 12, 30)
        if 0 <= serial < 1:
            return (base + dt.timedelta(seconds=round(serial * 86400))).time().isoformat()
        if serial < 0 or (not date1904 and serial < 61):
            return None  # Excel's fictitious 1900-02-29 makes these ambiguous
        value = base + dt.timedelta(seconds=round(serial * 86400))
    except (ValueError, OverflowError):
        return None
    return value.date().isoformat() if value.time() == dt.time() else value.isoformat()


def read_xlsx(package: Package, part: str, root: ET.Element):
    args = package.archive.args
    relations = package.relations(part)
    targets = {kind: target for kind, target in relations.values()}
    shared = []
    if (name := targets.get("sharedStrings")) and package.archive.has(name):
        shared = [inline_text(item, trim=False) for item in package.xml(name) if local(item) == "si"]
    dates = date_styles(package, targets.get("styles"))
    date1904 = any(e.get("date1904") in ("1", "true") for e in iterate(root, "workbookPr"))
    sheets, warnings, total, chars = [], [], 0, 0
    for sheet in iterate(root, "sheet"):
        relation = relations.get(relation_id(sheet))
        if relation is None or relation[0] != "worksheet":
            warnings.append(f"sheet {sheet.get('name')!r} is not a readable worksheet")
            continue
        cells: list = []
        sheets.append({"name": sheet.get("name"), "state": sheet.get("state", "visible"),
                       "cells": cells})
        for cell in iterate(package.xml(relation[1]), "c"):
            parts = {local(e): e for e in cell}
            kind = cell.get("t", "n")
            raw = parts["v"].text if "v" in parts else None
            formula = parts["f"].text if "f" in parts else None
            if kind == "inlineStr" and "is" in parts:
                kind, value = "string", inline_text(parts["is"], trim=False)
            elif raw is None:
                if not formula:
                    continue
                kind, value = "empty", None
            elif kind == "s":
                index = int(raw) if raw.isdigit() else -1
                if not 0 <= index < len(shared):
                    raise Failure("invalid_document", f"bad shared string index {raw!r}")
                kind, value = "string", shared[index]
            elif kind == "b":
                kind, value = "boolean", raw == "1"
            elif kind == "e":
                kind, value = "error", raw
            elif kind == "n":
                kind, value = "number", raw  # text keeps every digit
                style = cell.get("s", "0")
                if style.isdigit() and int(style) in dates and (iso := excel_date(raw, date1904)):
                    kind, value = "date", iso
            else:
                kind, value = ("date" if kind == "d" else "string"), raw
            # Shared strings can repeat one long value in many cells, so count here.
            if total >= args.max_cells or chars >= args.max_chars:
                return {"sheets": sheets}, warnings + [f"stopped after {total} cells"]
            total += 1
            entry = {"ref": cell.get("r"), "type": kind, "value": value}
            if formula:
                entry["formula"] = formula
            chars += len(value) if isinstance(value, str) else 8
            cells.append(entry)
    return {"sheets": sheets}, warnings


def read_pptx(package: Package, part: str, root: ET.Element):
    relations = package.relations(part)
    slides, warnings = [], []
    for number, slide_id in enumerate(iterate(root, "sldId"), 1):
        relation = relations.get(relation_id(slide_id))
        if relation is None:
            warnings.append(f"slide {number} is missing")
            continue
        slide = package.xml(relation[1])
        notes = []
        for kind, target in package.relations(relation[1]).values():
            if kind == "notesSlide" and package.archive.has(target):
                notes += blocks(package.xml(target))
        slides.append({"number": number, "hidden": slide.get("show") in ("0", "false"),
                       "blocks": blocks(slide), "notes": notes})
    return {"slides": slides}, warnings


READERS = {"document": ("docx", read_docx), "workbook": ("xlsx", read_xlsx),
           "presentation": ("pptx", read_pptx)}


def command_office(args):
    with open_input(args.file, args) as handle:
        if handle.read(8) == b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1":
            raise Failure("unsupported_format",
                          "legacy or password-protected Office file (OLE); not supported")
        handle.seek(0)
        package = Package(Archive(handle, args))
        main = next((target for kind, target in package.relations("").values()
                     if kind == "officeDocument"), None)
        if main is None:
            raise Failure("unsupported_format", "not an OOXML document (docx, xlsx or pptx)")
        root = package.xml(main)
        if local(root) not in READERS:
            raise Failure("unsupported_format", f"unsupported main part <{local(root)}>")
        kind, reader = READERS[local(root)]
        data, warnings = reader(package, main, root)
        data = {"properties": package.properties(), **data}
    stopped = any(w.startswith("stopped after") for w in warnings)
    return kind, data, warnings, stopped


# --- feeds and sitemaps ------------------------------------------------------

def text_of(element) -> str | None:
    if element is None:
        return None
    return "".join(element.itertext()).strip() or None


def child(element: ET.Element, *names: str):
    """First child by name, in the element's own namespace unless one is given."""
    own = element.tag[: -len(local(element))]
    for name in names:
        found = element.find(name if name.startswith("{") else own + name)
        if found is not None:
            return found
    return None


def atom_link(element: ET.Element):
    for link in element.findall(ATOM + "link"):
        if link.get("rel", "alternate") == "alternate":
            return link.get("href")
    return None


def rss_item(item: ET.Element) -> dict:
    dublin = "{http://purl.org/dc/elements/1.1/}"
    content = "{http://purl.org/rss/1.0/modules/content/}encoded"
    return {
        "title": text_of(child(item, "title")),
        "link": text_of(child(item, "link")) or atom_link(item),
        "id": text_of(child(item, "guid")),
        "published": text_of(child(item, "pubDate", dublin + "date")),
        "author": text_of(child(item, "author", dublin + "creator")),
        "summary": text_of(child(item, "description", content)),
    }


def atom_item(entry: ET.Element) -> dict:
    author = child(entry, "author")
    return {
        "title": text_of(child(entry, "title")),
        "link": atom_link(entry),
        "id": text_of(child(entry, "id")),
        "published": text_of(child(entry, "published")),
        "updated": text_of(child(entry, "updated")),
        "author": None if author is None else text_of(child(author, "name")),
        "summary": text_of(child(entry, "summary", "content")),
    }


def command_feed(args):
    data = read_all(args.file, args)
    if data[:2] == b"\x1f\x8b":
        try:
            with gzip.GzipFile(fileobj=io.BytesIO(data)) as stream:
                data = stream.read(args.max_member_bytes + 1)
        except (OSError, EOFError, zlib.error) as exc:
            raise Failure("invalid_input", f"bad gzip data: {exc}") from None
    if len(data) > args.max_member_bytes:
        raise Limit(f"feed is larger than {args.max_member_bytes} bytes")
    root = parse_xml(data, args.max_elements)
    name = local(root)
    title = link = None
    if name in ("rss", "RDF"):
        channel = next((e for e in root if local(e) == "channel"), None)
        if channel is None:
            raise Failure("invalid_document", "feed has no channel")
        title = text_of(child(channel, "title"))
        link = text_of(child(channel, "link"))
        holder = channel if name == "rss" else root
        kind, make = ("rss" if name == "rss" else "rss1"), rss_item
        elements = [e for e in holder if local(e) == "item"]
    elif root.tag == ATOM + "feed":
        title, link = text_of(child(root, "title")), atom_link(root)
        kind, make = "atom", atom_item
        elements = root.findall(ATOM + "entry")
    elif name in ("urlset", "sitemapindex"):
        kind = "sitemap" if name == "urlset" else "sitemap_index"
        wanted = "url" if name == "urlset" else "sitemap"
        elements = [e for e in root if local(e) == wanted]

        def make(entry):
            return {key: text_of(child(entry, key))
                    for key in ("loc", "lastmod", "changefreq", "priority")}
    else:
        raise Failure("unsupported_format", f"not a feed or sitemap: <{name}>")
    items = [{k: v for k, v in make(e).items() if v is not None}
             for e in elements[: args.max_items]]
    result = {"title": title, "link": link, "total_items": len(elements), "items": items}
    return kind, result, [], len(elements) > args.max_items


# --- ocr ---------------------------------------------------------------------

IMAGE_MAGIC = [
    (rb"\x89PNG\r\n\x1a\n", "png"), (rb"\xff\xd8\xff", "jpg"),
    (rb"II\*\x00|MM\x00\*", "tif"), (rb"GIF8[79]a", "gif"),
    (rb"RIFF....WEBP", "webp"), (rb"BM", "bmp"), (rb"P[1-6]\s", "pnm"),
]


def find_tool(name: str) -> str:
    # Relative PATH entries could pick up a program planted next to the documents.
    path = os.pathsep.join(p for p in os.environ.get("PATH", "").split(os.pathsep)
                           if os.path.isabs(p))
    found = shutil.which(name, path=path)
    if not found:
        raise MissingTool("missing_tool", f"{name} is not installed or not on PATH")
    return found


def run_tool(argv: list[str], work: str, args) -> str:
    def limit_child():
        for kind, value in ((resource.RLIMIT_CPU, args.timeout + 5),
                            (resource.RLIMIT_AS, args.max_memory_mib * MIB),
                            (resource.RLIMIT_FSIZE, MAX_TOOL_FILE),
                            (resource.RLIMIT_CORE, 0)):
            hard = resource.getrlimit(kind)[1]
            if hard != resource.RLIM_INFINITY:
                value = min(value, hard)
            try:
                resource.setrlimit(kind, (value, hard))
            except (ValueError, OSError):
                pass  # macOS refuses RLIMIT_AS

    keep = ("PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "TESSDATA_PREFIX",
            "FONTCONFIG_PATH", "FONTCONFIG_FILE")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.update(HOME=work, TMPDIR=work, LC_ALL="C.UTF-8", OMP_THREAD_LIMIT="1")
    name = os.path.basename(argv[0])
    out_path, err_path = os.path.join(work, "stdout"), os.path.join(work, "stderr")
    with open(out_path, "wb") as out, open(err_path, "wb") as err:
        process = subprocess.Popen(argv, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                   stdout=out, stderr=err, preexec_fn=limit_child)
        try:
            process.wait()
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    if process.returncode:
        with open(err_path, "rb") as err:
            err.seek(max(0, os.path.getsize(err_path) - 500))
            tail = err.read().decode("utf-8", "replace").strip()
        if process.returncode < 0:
            raise Limit(f"{name} was killed by signal {-process.returncode}: {tail}")
        raise ToolFailed("tool_failed", f"{name} exited {process.returncode}: {tail}")
    with open(out_path, "rb") as out:
        return out.read(args.max_chars * 4 + 65536).decode("utf-8", "replace")


def recognise(tesseract: str, image: str, work: str, args) -> str:
    # Tesseract treats an input it cannot identify as a LIST of files to open.
    # Passing our own one-line list means the document is only ever decoded as an image.
    listing = os.path.join(work, "images.txt")
    with open(listing, "w", encoding="utf-8") as handle:
        handle.write(image + "\n")
    return run_tool([tesseract, listing, "stdout", "-l", args.lang], work, args).strip("\f\n ")


def command_ocr(args):
    if not re.fullmatch(r"[A-Za-z0-9_]+(\+[A-Za-z0-9_]+)*", args.lang):
        raise Usage("usage", "--lang must look like eng or eng+spa")
    data = read_all(args.file, args)
    if data.startswith(b"%PDF-"):
        kind = "pdf"
    else:
        kind = next((k for magic, k in IMAGE_MAGIC if re.match(magic, data, re.S)), None)
        if kind is None:
            raise Failure("unsupported_format", "OCR accepts PDF, PNG, JPEG, TIFF, GIF, "
                                                "WebP, BMP or PNM")
    tesseract = find_tool("tesseract")
    warnings, pages, truncated, used = [], [], False, 0
    with tempfile.TemporaryDirectory(prefix="pirgano-ocr-") as work:
        source = os.path.join(work, "input." + kind)
        with open(source, "wb") as handle:
            handle.write(data)
        if kind != "pdf":
            if kind in ("tif", "gif", "webp"):
                warnings.append("only the first frame of a multi-frame image is read")
            pages.append({"page": 1, "text": recognise(tesseract, source, work, args)})
        else:
            pdfinfo, pdftoppm = find_tool("pdfinfo"), find_tool("pdftoppm")
            counts = re.findall(r"^Pages:\s+(\d+)", run_tool([pdfinfo, source], work, args), re.M)
            if not counts:
                raise ToolFailed("tool_failed", "pdfinfo did not report a page count")
            total = int(counts[-1])  # earlier lines come from document metadata
            if args.first_page > total:
                raise Usage("usage", f"--first-page is past the last page ({total})")
            last = min(total, args.first_page + args.max_pages - 1)
            for number in range(args.first_page, last + 1):
                if used >= args.max_chars:
                    truncated = True
                    break
                base = os.path.join(work, "page")
                run_tool([pdftoppm, "-f", str(number), "-l", str(number), "-r", str(args.dpi),
                          "-gray", "-png", "-singlefile", source, base], work, args)
                text = recognise(tesseract, base + ".png", work, args)
                used += len(text)
                pages.append({"page": number, "text": text})
                os.unlink(base + ".png")
            if last < total:
                truncated = True
                warnings.append(f"read up to page {last} of {total}")
    return kind, {"language": args.lang, "pages": pages}, warnings, truncated


def command_zip(args):
    with open_input(args.file, args) as handle:
        archive = Archive(handle, args)
        if args.action == "list":
            data, warnings = zip_list(archive)
            return "zip", data, warnings, False
        data, truncated = zip_read(archive, args.member, args.max_chars)
        return "zip", data, [], truncated


def command_doctor(args):
    tools = {}
    for name in ("tesseract", "pdfinfo", "pdftoppm"):
        try:
            tools[name] = find_tool(name)
        except MissingTool:
            tools[name] = None
    languages = []
    if tools["tesseract"]:
        with tempfile.TemporaryDirectory(prefix="pirgano-doctor-") as work:
            listed = run_tool([tools["tesseract"], "--list-langs"], work, args)
        languages = [line for line in listed.splitlines()[1:] if line]
    data = {"tools": tools, "languages": languages,
            "ocr_images": bool(tools["tesseract"]),
            "ocr_pdf": all(tools.values())}
    return "doctor", data, [], False


# --- cli ---------------------------------------------------------------------

def clip(value, budget: list):
    """Spend a shared character budget over every string; long ones get cut."""
    if isinstance(value, str):
        if len(value) > 200 and len(value) > budget[0]:
            value = value[: max(budget[0], 200)]
            budget[1] = True
        budget[0] -= len(value)
        return value
    if isinstance(value, dict):
        return {key: clip(item, budget) for key, item in value.items()}
    if isinstance(value, list):
        out = []
        for item in value:
            if budget[0] <= 0:
                budget[1] = True
                break
            out.append(clip(item, budget))
        return out
    return value


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise Usage("usage", message)


def bounded(low: int, high: int):
    def convert(text):
        value = int(text)
        if not low <= value <= high:
            raise argparse.ArgumentTypeError(f"must be between {low} and {high}")
        return value
    return convert


def build_parser() -> Parser:
    common = Parser(add_help=False)
    for flag, default, high in (
        ("--max-input-bytes", 50 * MIB, 1024 * MIB),
        ("--max-member-bytes", 32 * MIB, 256 * MIB),
        ("--max-total-bytes", 128 * MIB, 1024 * MIB),
        ("--max-entries", 10_000, 100_000),
        ("--max-ratio", 200, 10_000),
        ("--max-elements", 1_000_000, 10_000_000),
        ("--max-chars", 200_000, 5_000_000),
        ("--max-memory-mib", 1024, 16_384),
        ("--timeout", 60, 3600),
    ):
        common.add_argument(flag, type=bounded(1, high), default=default, metavar="N",
                            help=f"default {default}")
    common.add_argument("--root", metavar="DIR", help="only read files beneath DIR")

    parser = Parser(prog="pirgano-documents", description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True, parser_class=Parser)

    office = commands.add_parser("office", parents=[common], help="docx, xlsx or pptx to JSON")
    office.add_argument("file")
    office.add_argument("--max-cells", type=bounded(1, 2_000_000), default=50_000)

    archive = commands.add_parser("zip", help="list or read a ZIP without extracting")
    actions = archive.add_subparsers(dest="action", required=True, parser_class=Parser)
    actions.add_parser("list", parents=[common]).add_argument("file")
    reader = actions.add_parser("read", parents=[common])
    reader.add_argument("file")
    reader.add_argument("member")

    feed = commands.add_parser("feed", parents=[common], help="RSS, Atom or sitemap file")
    feed.add_argument("file")
    feed.add_argument("--max-items", type=bounded(1, 100_000), default=500)

    ocr = commands.add_parser("ocr", parents=[common], help="text from a PDF or image")
    ocr.add_argument("file")
    ocr.add_argument("--lang", default="eng")
    ocr.add_argument("--first-page", type=bounded(1, 1_000_000), default=1)
    ocr.add_argument("--max-pages", type=bounded(1, 500), default=10)
    ocr.add_argument("--dpi", type=bounded(72, 600), default=200)

    commands.add_parser("doctor", parents=[common], help="report optional OCR tools")
    return parser


COMMANDS = {"office": command_office, "zip": command_zip, "feed": command_feed,
            "ocr": command_ocr, "doctor": command_doctor}


def emit(payload: dict) -> None:
    text = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    # Undecodable bytes in file names become \udcxx escapes, which stays valid JSON.
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace") + b"\n")
    sys.stdout.flush()


def on_signal(number, _frame):
    if number == signal.SIGALRM:
        raise Limit("time limit reached")
    raise Failure("interrupted", "terminated")


def run(args) -> dict:
    signal.signal(signal.SIGALRM, on_signal)
    signal.signal(signal.SIGTERM, on_signal)
    hard = resource.getrlimit(resource.RLIMIT_AS)[1]
    soft = args.max_memory_mib * MIB
    if hard != resource.RLIM_INFINITY:
        soft = min(soft, hard)
    try:
        resource.setrlimit(resource.RLIMIT_AS, (soft, hard))
    except (ValueError, OSError):
        pass
    signal.alarm(args.timeout)
    try:
        kind, data, warnings, truncated = COMMANDS[args.command](args)
    finally:
        signal.alarm(0)
    budget = [args.max_chars, False]
    # zip read bounds its own content, and cutting base64 again would corrupt it.
    if not (args.command == "zip" and args.action == "read"):
        data = clip(data, budget)
    return {"ok": True, "schema": SCHEMA, "command": args.command, "format": kind,
            "truncated": truncated or budget[1], "warnings": warnings, "data": data}


def main(argv=None) -> int:
    try:
        emit(run(build_parser().parse_args(argv)))
        return 0
    except Failure as exc:
        failure = exc
    except (MemoryError, RecursionError):
        failure = Limit("memory or recursion limit reached")
    except KeyboardInterrupt:
        failure = Failure("interrupted", "interrupted")
    except BrokenPipeError:
        return 1
    except Exception as exc:  # keep the JSON contract for anything unforeseen
        failure = ToolFailed("internal_error", f"{type(exc).__name__}: {exc}")
    emit({"ok": False, "schema": SCHEMA,
          "error": {"code": failure.code, "message": str(failure)}})
    return failure.exit_code


if __name__ == "__main__":
    sys.exit(main())
