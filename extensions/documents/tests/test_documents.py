"""Offline tests. Every fixture is generated here; OCR tests skip without the tools.

    python3 -m unittest discover -s extensions/documents/tests -v
"""

import base64
import gzip
import importlib.util
import io
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
import warnings
import zipfile
import zlib
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "pirgano_documents.py"
R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
S = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
P = "http://schemas.openxmlformats.org/presentationml/2006/main"
A = "http://schemas.openxmlformats.org/drawingml/2006/main"
MC = "http://schemas.openxmlformats.org/markup-compatibility/2006"
BOMB = ('<?xml version="1.0"?><!DOCTYPE r [<!ENTITY a "aaaaaaaaaa">'
        '<!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]><r>&b;</r>')


def rels(*entries):
    body = "".join(
        f'<Relationship Id="{i}" Type="{R}/{kind}" Target="{target}"{extra}/>'
        for i, kind, target, extra in (e + ("",) * (4 - len(e)) for e in entries))
    return ('<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/'
            f'relationships">{body}</Relationships>')


class Base(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.tmp = Path(temp.name)

    def write(self, name, data):
        path = self.tmp / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode() if isinstance(data, str) else data)
        return path

    def archive(self, name, members, compression=zipfile.ZIP_DEFLATED):
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w", compression) as out, warnings.catch_warnings():
            warnings.simplefilter("ignore")  # duplicate names are deliberate
            for entry, data in members:
                out.writestr(entry, data)
        return self.write(name, buffer.getvalue())

    def cli(self, *args, code=0, env=None):
        done = subprocess.run([sys.executable, "-I", str(SCRIPT), *map(str, args)],
                              capture_output=True, timeout=120, env=env, cwd=self.tmp)
        self.assertEqual(done.stderr, b"")
        self.assertEqual(done.returncode, code, done.stdout[:2000])
        result = json.loads(done.stdout)
        self.assertEqual(result["ok"], code == 0)
        return result

    def fails(self, code_name, exit_code, *args, **kwargs):
        result = self.cli(*args, code=exit_code, **kwargs)
        self.assertEqual(result["error"]["code"], code_name, result)
        return result["error"]["message"]


class OfficeTests(Base):
    def docx(self, body, extra=(), relations=()):
        return self.archive("a.docx", [
            ("_rels/.rels", rels(("r1", "officeDocument", "word/document.xml"))),
            ("word/document.xml",
             f'<w:document xmlns:w="{W}" xmlns:mc="{MC}"><w:body>{body}</w:body></w:document>'),
            ("word/_rels/document.xml.rels", rels(*relations)),
            *extra])

    def test_docx(self):
        body = (
            '<w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr>'
            '<w:r><w:t>Informe</w:t><w:tab/><w:t>año</w:t></w:r>'
            '<w:del><w:r><w:delText>BORRADO</w:delText></w:r></w:del>'
            '<w:r><w:instrText>PAGE</w:instrText></w:r></w:p>'
            '<w:p><mc:AlternateContent><mc:Choice><w:r><w:t>una vez</w:t></w:r></mc:Choice>'
            '<mc:Fallback><w:r><w:t>una vez</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>'
            '<w:sdt><w:sdtContent><w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>'
            '<w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:sdtContent></w:sdt>')
        note = (f'<w:footnotes xmlns:w="{W}"><w:footnote w:type="separator"><w:p><w:r>'
                '<w:t>sep</w:t></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r>'
                '<w:t>nota</w:t></w:r></w:p></w:footnote></w:footnotes>')
        header = f'<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>Cabecera</w:t></w:r></w:p></w:hdr>'
        core = ('<cp:coreProperties xmlns:cp="urn:c" xmlns:dc="urn:d"><dc:title>T</dc:title>'
                '</cp:coreProperties>')
        path = self.docx(body, [("word/footnotes.xml", note), ("word/header1.xml", header),
                                ("docProps/core.xml", core)],
                         [("r2", "footnotes", "footnotes.xml"), ("r3", "header", "header1.xml")])
        result = self.cli("office", path)
        self.assertEqual(result["format"], "docx")
        data = result["data"]
        self.assertEqual(data["blocks"], [
            {"type": "paragraph", "text": "Informe\taño"},
            {"type": "paragraph", "text": "una vez"},
            {"type": "table", "rows": [["A", "B"]]}])
        self.assertEqual([b["text"] for b in data["footnotes"]], ["nota"])
        self.assertEqual([b["text"] for b in data["headers"]], ["Cabecera"])
        self.assertEqual(data["properties"], {"title": "T"})

    def test_docx_truncation(self):
        paragraph = f"<w:p><w:r><w:t>{'x' * 1000}</w:t></w:r></w:p>"
        result = self.cli("office", self.docx(paragraph * 20), "--max-chars", "1500")
        self.assertTrue(result["truncated"])
        self.assertLess(len(json.dumps(result)), 3000)

    def xlsx(self, date1904=False):
        sheet = (
            f'<worksheet xmlns="{S}"><sheetData><row r="1">'
            '<c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c>'
            '<c r="C1" t="inlineStr"><is><t xml:space="preserve"> en línea </t></is></c>'
            '<c r="D1" t="b"><v>1</v></c><c r="E1"><v>12345678901234567890</v></c>'
            '<c r="F1" s="1"><v>45000</v></c><c r="G1" s="2"><v>45000.5</v></c>'
            '<c r="H1"><f>SUM(E1)</f><v>3</v></c><c r="I1" s="3"><v>1.5</v></c>'
            '<c r="J1" t="e"><v>#DIV/0!</v></c><c r="K1"/>'
            '</row></sheetData></worksheet>')
        workbook = (
            f'<workbook xmlns="{S}" xmlns:r="{R}">'
            + ('<workbookPr date1904="1"/>' if date1904 else "") +
            '<sheets><sheet name="Datos" sheetId="1" r:id="s1"/>'
            '<sheet name="Oculta" sheetId="2" state="hidden" r:id="s2"/></sheets></workbook>')
        strings = (f'<sst xmlns="{S}"><si><t>simple</t></si><si><r><t>ri</t></r><r><t>co</t></r>'
                   '<rPh><t>no</t></rPh></si></sst>')
        styles = (f'<styleSheet xmlns="{S}"><numFmts>'
                  '<numFmt numFmtId="164" formatCode="yyyy-mm-dd hh:mm"/>'
                  '<numFmt numFmtId="165" formatCode="[h]:mm"/></numFmts><cellXfs>'
                  '<xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/>'
                  '<xf numFmtId="165"/></cellXfs></styleSheet>')
        other = (f'<worksheet xmlns="{S}"><sheetData><row><c r="A1"><v>1</v></c></row>'
                 '</sheetData></worksheet>')
        return self.archive("a.xlsx", [
            ("_rels/.rels", rels(("r", "officeDocument", "/xl/workbook.xml"))),
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", rels(
                ("s1", "worksheet", "worksheets/sheet1.xml"),
                ("s2", "worksheet", "worksheets/sheet2.xml"),
                ("s3", "sharedStrings", "sharedStrings.xml"),
                ("s4", "styles", "styles.xml"))),
            ("xl/sharedStrings.xml", strings), ("xl/styles.xml", styles),
            ("xl/worksheets/sheet1.xml", sheet), ("xl/worksheets/sheet2.xml", other)])

    def test_xlsx(self):
        result = self.cli("office", self.xlsx())
        self.assertEqual(result["format"], "xlsx")
        first, hidden = result["data"]["sheets"]
        self.assertEqual((hidden["name"], hidden["state"]), ("Oculta", "hidden"))
        cells = {c["ref"]: (c["type"], c["value"]) for c in first["cells"]}
        self.assertEqual(cells, {
            "A1": ("string", "simple"), "B1": ("string", "rico"), "C1": ("string", " en línea "),
            "D1": ("boolean", True), "E1": ("number", "12345678901234567890"),
            "F1": ("date", "2023-03-15"), "G1": ("date", "2023-03-15T12:00:00"),
            "H1": ("number", "3"), "I1": ("number", "1.5"), "J1": ("error", "#DIV/0!")})
        self.assertEqual(next(c for c in first["cells"] if c["ref"] == "H1")["formula"], "SUM(E1)")

    def test_xlsx_1904_and_cell_limit(self):
        result = self.cli("office", self.xlsx(date1904=True))
        cells = {c["ref"]: c["value"] for c in result["data"]["sheets"][0]["cells"]}
        self.assertEqual(cells["F1"], "2027-03-16")
        result = self.cli("office", self.xlsx(), "--max-cells", "3")
        self.assertTrue(result["truncated"])
        self.assertEqual(len(result["data"]["sheets"][0]["cells"]), 3)

    def test_pptx_order_notes_tables(self):
        def slide(text, show=""):
            return (f'<p:sld xmlns:p="{P}" xmlns:a="{A}"{show}><p:cSld><p:spTree><p:sp><p:txBody>'
                    f'<a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>{table}'
                    '</p:spTree></p:cSld></p:sld>')
        table = ('<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p>'
                 '<a:r><a:t>celda</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl>'
                 '</a:graphicData></a:graphic></p:graphicFrame>')
        notes = (f'<p:notes xmlns:p="{P}" xmlns:a="{A}"><a:p><a:r><a:t>apunte</a:t></a:r>'
                 '<a:fld type="slidenum"><a:t>7</a:t></a:fld></a:p></p:notes>')
        path = self.archive("a.pptx", [
            ("_rels/.rels", rels(("r", "officeDocument", "ppt/presentation.xml"))),
            ("ppt/presentation.xml",
             f'<p:presentation xmlns:p="{P}" xmlns:r="{R}"><p:sldIdLst>'
             '<p:sldId id="256" r:id="b"/><p:sldId id="257" r:id="a"/>'
             '</p:sldIdLst></p:presentation>'),
            ("ppt/_rels/presentation.xml.rels", rels(
                ("a", "slide", "slides/slide1.xml"), ("b", "slide", "slides/slide2.xml"))),
            ("ppt/slides/slide1.xml", slide("segunda", ' show="0"')),
            ("ppt/slides/slide2.xml", slide("primera")),
            ("ppt/slides/_rels/slide2.xml.rels",
             rels(("n", "notesSlide", "../notesSlides/notesSlide1.xml"))),
            ("ppt/notesSlides/notesSlide1.xml", notes)])
        result = self.cli("office", path)
        self.assertEqual(result["format"], "pptx")
        first, second = result["data"]["slides"]
        self.assertEqual(first["blocks"][0]["text"], "primera")
        self.assertEqual(first["blocks"][1]["rows"], [["celda"]])
        self.assertEqual(first["notes"], [{"type": "paragraph", "text": "apunte"}])
        self.assertEqual((second["blocks"][0]["text"], second["hidden"]), ("segunda", True))

    def test_entities_rejected_in_any_encoding(self):
        for name, part in (("u8", BOMB.encode()),
                           ("u16", BOMB.replace('"1.0"', '"1.0" encoding="UTF-16"').encode("utf-16"))):
            with self.subTest(name):
                path = self.archive(f"{name}.docx", [
                    ("_rels/.rels", rels(("r", "officeDocument", "word/document.xml"))),
                    ("word/document.xml", part)])
                self.fails("unsafe_xml", 1, "office", path)

    def test_hostile_xml(self):
        self.fails("invalid_xml", 1, "office", self.docx("<w:p>"))
        deep = "<w:sdt>" * 300 + "</w:sdt>" * 300
        self.fails("limit_exceeded", 4, "office", self.docx(deep))
        self.fails("limit_exceeded", 4, "office", self.docx("<w:p/>" * 500),
                   "--max-elements", "100")

    def test_external_and_escaping_relationships_are_ignored(self):
        path = self.docx("<w:p/>", relations=[
            ("x", "header", "file:///etc/passwd", ' TargetMode="External"'),
            ("y", "footer", "../../../../etc/passwd")])
        data = self.cli("office", path)["data"]
        self.assertEqual((data["headers"], data["footers"]), ([], []))

    def test_unsupported_inputs(self):
        ole = self.write("old.doc", bytes.fromhex("d0cf11e0a1b11ae1") + b"\0" * 600)
        self.fails("unsupported_format", 1, "office", ole)
        self.fails("invalid_archive", 1, "office", self.write("x.docx", "plain text"))
        self.fails("unsupported_format", 1, "office", self.archive("z.zip", [("a", "b")]))
        twice = self.archive("d.docx", [("_rels/.rels", rels()), ("_rels/.rels", rels())])
        self.fails("invalid_archive", 1, "office", twice)


class ZipTests(Base):
    def test_list_flags_without_extracting(self):
        link = zipfile.ZipInfo("link")
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        path = self.archive("a.zip", [("../escape", "x"), ("/abs", "x"), ("C:\\win", "x"),
                                      ("dup", "1"), ("dup", "2"), (link, "/etc/passwd"),
                                      ("dir/ok.txt", "hola")])
        before = sorted(self.tmp.rglob("*"))
        result = self.cli("zip", "list", path)
        flags = {e["name"]: e["flags"] for e in result["data"]["entries"]}
        self.assertEqual(flags["../escape"], ["unsafe_path"])
        self.assertEqual(flags["/abs"], ["unsafe_path"])
        self.assertEqual(flags["C:\\win"], ["unsafe_path"])
        self.assertEqual(flags["dup"], ["duplicate"])
        self.assertEqual(flags["link"], ["symlink"])
        self.assertEqual(flags["dir/ok.txt"], [])
        self.assertEqual(len(result["warnings"]), 2)
        self.assertEqual(self.cli("zip", "read", path, "../escape")["data"]["content"], "x")
        self.assertEqual(sorted(self.tmp.rglob("*")), before)

    def test_list_respects_output_budget(self):
        many = self.archive("many.zip", [(f"file-{i}", "") for i in range(200)])
        result = self.cli("zip", "list", many, "--max-chars", "100")
        self.assertTrue(result["truncated"])
        self.assertLess(len(result["data"]["entries"]), 20)

    def test_read(self):
        path = self.archive("a.zip", [("t", "áéí" * 100), ("b", bytes(range(256)))])
        self.assertEqual(self.cli("zip", "read", path, "t")["data"]["content"], "áéí" * 100)
        short = self.cli("zip", "read", path, "t", "--max-chars", "5")
        self.assertEqual((short["data"]["content"], short["truncated"]), ("áéíáé", True))
        data = self.cli("zip", "read", path, "b")["data"]
        self.assertEqual(base64.b64decode(data["content"]), bytes(range(256)))
        self.fails("not_found", 1, "zip", "read", path, "nope")

    def test_bombs_and_budgets(self):
        bomb = self.archive("bomb.zip", [("z", b"\0" * (20 << 20))])
        self.assertIn("ratio", self.fails("limit_exceeded", 4, "zip", "read", bomb, "z"))
        self.fails("limit_exceeded", 4, "zip", "read", bomb, "z", "--max-ratio", "10000",
                   "--max-member-bytes", "1000000")
        self.fails("limit_exceeded", 4, "zip", "read", bomb, "z", "--max-ratio", "10000",
                   "--max-total-bytes", "1000000")
        many = self.archive("many.zip", [(str(i), "") for i in range(50)])
        self.fails("limit_exceeded", 4, "zip", "list", many, "--max-entries", "10")
        self.fails("limit_exceeded", 4, "zip", "list", bomb, "--max-input-bytes", "100")

    def test_lying_size_header(self):
        path = self.archive("a.zip", [("z", b"A" * 100_000)])
        raw = bytearray(path.read_bytes())
        for signature, offset in ((b"PK\x03\x04", 22), (b"PK\x01\x02", 24)):
            at = raw.index(signature) + offset
            raw[at:at + 4] = (10).to_bytes(4, "little")
        path.write_bytes(raw)
        self.fails("invalid_archive", 1, "zip", "read", path, "z")

    def test_unsupported_and_corrupt(self):
        bz = self.archive("bz.zip", [("a", "a" * 100)], zipfile.ZIP_BZIP2)
        self.fails("unsupported_format", 1, "zip", "read", bz, "a")
        path = self.archive("enc.zip", [("a", "secret")])
        raw = bytearray(path.read_bytes())
        raw[raw.index(b"PK\x01\x02") + 8] |= 1
        path.write_bytes(raw)
        self.fails("unsupported_format", 1, "zip", "read", path, "a")
        path = self.archive("crc.zip", [("a", "hello world")], zipfile.ZIP_STORED)
        path.write_bytes(path.read_bytes().replace(b"hello", b"jello"))
        self.fails("invalid_archive", 1, "zip", "read", path, "a")
        self.fails("invalid_archive", 1, "zip", "list", self.write("no.zip", "nope"))


class FeedTests(Base):
    def feed(self, text, *args, **kwargs):
        return self.cli("feed", self.write("f.xml", text), *args, **kwargs)

    def test_rss(self):
        result = self.feed(
            '<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" '
            'xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:media="urn:m"><channel>'
            '<title>Noticias</title><link>https://e.es/</link><item><media:title>no</media:title>'
            '<title>Uno</title><link>https://e.es/1</link><guid>g1</guid>'
            '<pubDate>Mon, 07 Dec 2026 10:00:00 GMT</pubDate><dc:creator>Ana</dc:creator>'
            '<content:encoded><![CDATA[<p>cuerpo</p>]]></content:encoded></item>'
            '<item><title>Dos</title></item></channel></rss>', "--max-items", "1")
        self.assertEqual((result["format"], result["truncated"]), ("rss", True))
        self.assertEqual(result["data"]["total_items"], 2)
        self.assertEqual(result["data"]["items"], [{
            "title": "Uno", "link": "https://e.es/1", "id": "g1", "author": "Ana",
            "published": "Mon, 07 Dec 2026 10:00:00 GMT", "summary": "<p>cuerpo</p>"}])

    def test_atom_and_rss1(self):
        result = self.feed(
            '<feed xmlns="http://www.w3.org/2005/Atom"><title>F</title><entry><title>E</title>'
            '<link rel="self" href="s"/><link href="https://e.es/a"/><id>i</id>'
            '<updated>2026-12-01T00:00:00Z</updated><author><name>N</name></author>'
            '<content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml">hi <b>you</b></div>'
            '</content></entry></feed>')
        self.assertEqual(result["data"]["items"][0], {
            "title": "E", "link": "https://e.es/a", "id": "i", "author": "N",
            "updated": "2026-12-01T00:00:00Z", "summary": "hi you"})
        result = self.feed(
            '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" '
            'xmlns="http://purl.org/rss/1.0/"><channel><title>C</title></channel>'
            '<item><title>I</title><link>l</link></item></rdf:RDF>')
        self.assertEqual((result["format"], result["data"]["items"][0]["title"]), ("rss1", "I"))

    def test_sitemaps_and_gzip(self):
        ns = 'xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"'
        urlset = (f'<urlset {ns} xmlns:image="urn:i"><url><image:image><image:loc>no</image:loc>'
                  '</image:image><loc>https://e.es/a</loc><lastmod>2026-01-01</lastmod></url></urlset>')
        result = self.feed(gzip.compress(urlset.encode()))
        self.assertEqual(result["format"], "sitemap")
        self.assertEqual(result["data"]["items"],
                         [{"loc": "https://e.es/a", "lastmod": "2026-01-01"}])
        result = self.feed(f'<sitemapindex {ns}><sitemap><loc>x</loc></sitemap></sitemapindex>')
        self.assertEqual(result["format"], "sitemap_index")

    def test_hostile(self):
        secret = self.write("secret", "TOPSECRET")
        xxe = f'<!DOCTYPE rss [<!ENTITY x SYSTEM "file://{secret}">]><rss>&x;</rss>'
        result = self.feed(xxe, code=1)
        self.assertNotIn("TOPSECRET", json.dumps(result))
        self.assertEqual(result["error"]["code"], "unsafe_xml")
        self.fails("unsupported_format", 1, "feed", self.write("h.xml", "<html/>"))
        self.fails("invalid_xml", 1, "feed", self.write("e.xml", ""))
        bomb = self.write("b.gz", gzip.compress(b"<rss>" + b" " * (5 << 20) + b"</rss>"))
        self.fails("limit_exceeded", 4, "feed", bomb, "--max-member-bytes", "100000")
        self.fails("invalid_input", 1, "feed", self.write("t.gz", b"\x1f\x8b garbage"))


class PathAndCliTests(Base):
    def test_only_regular_local_files(self):
        self.fails("path_denied", 1, "feed", "https://example.com/feed.xml")
        self.fails("path_denied", 1, "feed", "file:///etc/passwd")
        self.fails("path_denied", 1, "feed", self.tmp)
        self.fails("path_denied", 1, "feed", "/dev/zero")
        self.fails("path_denied", 1, "feed", self.tmp / "missing")
        os.mkfifo(self.tmp / "fifo")
        self.fails("path_denied", 1, "feed", self.tmp / "fifo")

    def test_root_confinement(self):
        root = self.tmp / "root"
        outside = self.write("outside.xml", "<urlset/>")
        inside = self.write("root/sub/in.xml", "<urlset/>")
        (root / "file-link").symlink_to(outside)
        (root / "dir-link").symlink_to(self.tmp)
        for good in ("sub/in.xml", inside):
            self.cli("feed", good, "--root", root)
        for bad in ("../outside.xml", outside, "file-link", "dir-link/outside.xml", "."):
            with self.subTest(str(bad)):
                self.fails("path_denied", 1, "feed", bad, "--root", root)
        (self.tmp / "root-alias").symlink_to(root)
        self.cli("feed", self.tmp / "root-alias" / "sub/in.xml", "--root", self.tmp / "root-alias")

    def test_usage_errors_are_json(self):
        for args in ((), ("nope",), ("feed",), ("feed", "x", "--timeout", "0"),
                     ("ocr", "x", "--lang", "../eng")):
            with self.subTest(args):
                self.fails("usage", 2, *args)

    def test_missing_tools(self):
        image = self.write("a.png", b"\x89PNG\r\n\x1a\n")
        empty = {"PATH": str(self.tmp)}
        self.fails("missing_tool", 3, "ocr", image, env=empty)
        self.assertEqual(self.cli("doctor", env=empty)["data"]["ocr_images"], False)

    def fake_tesseract(self, script):
        tool = self.write("bin/tesseract", "#!/bin/sh\n" + script)
        tool.chmod(0o755)
        return {"PATH": f"{tool.parent}:/usr/bin:/bin"}

    def test_tool_receives_a_list_not_the_document(self):
        env = self.fake_tesseract('cat "$1"; echo "$@"\n')
        image = self.write("-rf.png", b"\x89PNG\r\n\x1a\nxx")
        text = self.cli("ocr", "--", image.name, env=env)["data"]["pages"][0]["text"]
        self.assertRegex(text, r"/pirgano-ocr-\w+/input\.png\n.*/images\.txt stdout -l eng$")

    def test_timeout_kills_the_tool(self):
        marker = self.tmp / "pid"
        env = self.fake_tesseract(f'echo $$ > {marker}\nexec sleep 30\n')
        image = self.write("a.png", b"\x89PNG\r\n\x1a\n")
        started = time.monotonic()
        self.fails("limit_exceeded", 4, "ocr", image, "--timeout", "1", env=env)
        self.assertLess(time.monotonic() - started, 10)
        with self.assertRaises(ProcessLookupError):
            os.kill(int(marker.read_text()), 0)

    def test_tool_memory_limit(self):
        image = self.write("a.png", b"\x89PNG\r\n\x1a\n")
        env = self.fake_tesseract(f'exec {sys.executable} -c "bytearray(600 << 20)"\n')
        message = self.fails("tool_failed", 5, "ocr", image, "--max-memory-mib", "300", env=env)
        self.assertIn("MemoryError", message)
        self.cli("ocr", image, "--max-memory-mib", "2000", env=env)

    def test_tool_failure_and_output_limit(self):
        image = self.write("a.png", b"\x89PNG\r\n\x1a\n")
        env = self.fake_tesseract("echo broken >&2; exit 7\n")
        self.assertIn("broken", self.fails("tool_failed", 5, "ocr", image, env=env))
        env = self.fake_tesseract("yes | head -c 10000000\n")
        result = self.cli("ocr", image, "--max-chars", "1000", env=env)
        self.assertLessEqual(len(result["data"]["pages"][0]["text"]), 1000)
        self.assertTrue(result["truncated"])


def text_pdf(pages):
    """A minimal PDF with Helvetica text, one list of lines per page."""
    objects = ["<</Type/Catalog/Pages 2 0 R>>", None,
               "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>"]
    kids = []
    for lines in pages:
        stream = "".join(f"BT /F 28 Tf 40 {230 - 60 * i} Td ({line}) Tj ET\n"
                         for i, line in enumerate(lines))
        kids.append(f"{len(objects) + 1} 0 R")
        objects.append("<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 300]/Resources<</Font<</F 3 0 R>>"
                       f">>/Contents {len(objects) + 2} 0 R>>")
        objects.append(f"<</Length {len(stream)}>>stream\n{stream}endstream")
    objects[1] = f"<</Type/Pages/Kids[{' '.join(kids)}]/Count {len(kids)}>>"
    return pdf([o.encode("cp1252") for o in objects])


def pdf(objects):
    out = bytearray(b"%PDF-1.5\n")
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % o for o in offsets)
    out += b"trailer\n<</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, start)
    return bytes(out)


def scanned_pdf(pgms):
    """Image-only pages built from PGM renderings: no text layer at all."""
    objects = [b"<</Type/Catalog/Pages 2 0 R>>", None]
    kids = []
    for raw in pgms:
        magic, size, depth, pixels = raw.split(b"\n", 3)
        assert magic == b"P5" and depth == b"255"
        width, height = map(int, size.split())
        n = len(objects) + 1
        kids.append(b"%d 0 R" % n)
        objects.append(b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 300]/Resources<</XObject"
                       b"<</I %d 0 R>>>>/Contents %d 0 R>>" % (n + 1, n + 2))
        data = zlib.compress(pixels)
        objects.append(b"<</Type/XObject/Subtype/Image/Width %d/Height %d/ColorSpace/DeviceGray"
                       b"/BitsPerComponent 8/Filter/FlateDecode/Length %d>>stream\n%s\nendstream"
                       % (width, height, len(data), data))
        draw = b"q 612 0 0 300 0 0 cm /I Do Q"
        objects.append(b"<</Length %d>>stream\n%s\nendstream" % (len(draw), draw))
    objects[1] = b"<</Type/Pages/Kids[%s]/Count %d>>" % (b" ".join(kids), len(kids))
    return pdf(objects)


HAVE_OCR = all(shutil.which(t) for t in ("tesseract", "pdftoppm", "pdfinfo"))


@unittest.skipUnless(HAVE_OCR, "tesseract and poppler-utils are not on PATH")
class RealOcrTests(Base):
    def render(self, lines, *flags):
        source = self.write("src.pdf", text_pdf([lines]))
        subprocess.run(["pdftoppm", "-r", "150", "-singlefile", *flags, source, self.tmp / "img"],
                       check=True, capture_output=True)
        source.unlink()
        return next(self.tmp.glob("img.*"))

    def read(self, path, *args):
        result = self.cli("ocr", path, *args)
        return result, " ".join(p["text"] for p in result["data"]["pages"])

    def test_images(self):
        for flags, kind in ((("-png",), "png"), (("-jpeg",), "jpg"), (("-tiff",), "tif"),
                            (("-gray",), "pnm")):
            with self.subTest(kind):
                image = self.render(["Pirgano reads scanned pages", "Invoice 48213"], *flags)
                result, text = self.read(image)
                self.assertEqual(result["format"], kind)
                self.assertIn("Pirgano reads scanned pages", text)
                self.assertIn("48213", text)
                image.unlink()

    def test_scanned_pdf_and_page_limit(self):
        pgms = []
        for word in ("First page alpha", "Second page bravo", "Third page charlie"):
            image = self.render([word], "-gray")
            pgms.append(image.read_bytes())
            image.unlink()
        path = self.write("scan.pdf", scanned_pdf(pgms))
        result, text = self.read(path, "--max-pages", "2")
        self.assertEqual([p["page"] for p in result["data"]["pages"]], [1, 2])
        self.assertIn("alpha", text)
        self.assertIn("bravo", text)
        self.assertTrue(result["truncated"])
        result, text = self.read(path, "--first-page", "3")
        self.assertIn("charlie", text)
        self.assertFalse(result["truncated"])
        self.fails("usage", 2, "ocr", path, "--first-page", "4")

    def test_spanish(self):
        languages = self.cli("doctor")["data"]["languages"]
        if "spa" not in languages:
            self.skipTest("spa language data is not installed")
        _, text = self.read(self.render(["El camión pequeño llegó mañana"], "-png"),
                            "--lang", "spa")
        self.assertIn("camión pequeño llegó mañana", text)

    def test_file_list_is_not_followed(self):
        secret = self.render(["TOPSECRET WORDS"], "-png").rename(self.tmp / "secret.png")
        trap = self.write("trap.png", str(secret) + "\n")
        # Control: tesseract on its own opens the files named in such an input.
        control = subprocess.run(["tesseract", trap, "stdout"], capture_output=True, timeout=60)
        self.assertIn(b"TOPSECRET", control.stdout)
        # First layer: the CLI rejects content that is not an image.
        self.fails("unsupported_format", 1, "ocr", trap)
        # Second layer: even past that check, the named file is never opened.
        sys.dont_write_bytecode = True
        spec = importlib.util.spec_from_file_location("pirgano_documents", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        args = module.build_parser().parse_args(["ocr", str(trap)])
        work = self.tmp / "work"
        work.mkdir()
        with self.assertRaises(module.ToolFailed) as raised:
            module.recognise(module.find_tool("tesseract"), str(trap), str(work), args)
        self.assertNotIn("TOPSECRET", str(raised.exception))

    def test_broken_inputs(self):
        self.fails("tool_failed", 5, "ocr", self.write("bad.pdf", "%PDF-1.4\nnothing"))
        self.fails("tool_failed", 5, "ocr", self.write("bad.png", b"\x89PNG\r\n\x1a\njunk"))
        image = self.render(["x"], "-png")
        self.fails("tool_failed", 5, "ocr", image, "--lang", "zzz")


if __name__ == "__main__":
    unittest.main()
