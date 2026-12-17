mod common;

use base64::Engine;
use common::*;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;

fn s(path: &std::path::Path) -> &str {
    path.to_str().unwrap()
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn xlsx(date1904: bool) -> Vec<u8> {
    let sheet = format!(
        r#"<worksheet xmlns="{S_NS}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="inlineStr"><is><t xml:space="preserve"> en línea </t></is></c><c r="D1" t="b"><v>1</v></c><c r="E1"><v>12345678901234567890</v></c><c r="F1" s="1"><v>45000</v></c><c r="G1" s="2"><v>45000.5</v></c><c r="H1"><f>SUM(E1)</f><v>3</v></c><c r="I1" s="3"><v>1.5</v></c><c r="J1" t="e"><v>#DIV/0!</v></c><c r="K1"/></row></sheetData></worksheet>"#
    );
    let workbook = format!(
        r#"<workbook xmlns="{S_NS}" xmlns:r="{REL_NS}">{}{}<sheets><sheet name="Datos" sheetId="1" r:id="s1"/><sheet name="Oculta" sheetId="2" state="hidden" r:id="s2"/></sheets></workbook>"#,
        if date1904 {
            r#"<workbookPr date1904="1"/>"#
        } else {
            ""
        },
        ""
    );
    let strings = format!(
        r#"<sst xmlns="{S_NS}"><si><t>simple</t></si><si><r><t>ri</t></r><r><t>co</t></r><rPh><t>no</t></rPh></si></sst>"#
    );
    let styles = format!(
        r#"<styleSheet xmlns="{S_NS}"><numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd hh:mm"/><numFmt numFmtId="165" formatCode="[h]:mm"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="165"/></cellXfs></styleSheet>"#
    );
    let other = format!(
        r#"<worksheet xmlns="{S_NS}"><sheetData><row><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#
    );
    make_zip(
        &[
            ZipSpec::deflated(
                "_rels/.rels",
                rels3(&[("r", "officeDocument", "/xl/workbook.xml")]),
            ),
            ZipSpec::deflated("xl/workbook.xml", workbook),
            ZipSpec::deflated(
                "xl/_rels/workbook.xml.rels",
                rels3(&[
                    ("s1", "worksheet", "worksheets/sheet1.xml"),
                    ("s2", "worksheet", "worksheets/sheet2.xml"),
                    ("s3", "sharedStrings", "sharedStrings.xml"),
                    ("s4", "styles", "styles.xml"),
                ]),
            ),
            ZipSpec::deflated("xl/sharedStrings.xml", strings),
            ZipSpec::deflated("xl/styles.xml", styles),
            ZipSpec::deflated("xl/worksheets/sheet1.xml", sheet),
            ZipSpec::deflated("xl/worksheets/sheet2.xml", other),
        ],
        &[],
    )
}

fn pptx() -> Vec<u8> {
    let table = r#"<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>celda</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#.to_string();
    let slide = |text: &str, show: &str| {
        format!(
            r#"<p:sld xmlns:p="{P_NS}" xmlns:a="{A_NS}"{show}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>{table}</p:spTree></p:cSld></p:sld>"#
        )
    };
    let notes = format!(
        r#"<p:notes xmlns:p="{P_NS}" xmlns:a="{A_NS}"><a:p><a:r><a:t>apunte</a:t></a:r><a:fld type="slidenum"><a:t>7</a:t></a:fld></a:p></p:notes>"#
    );
    let presentation = format!(
        r#"<p:presentation xmlns:p="{P_NS}" xmlns:r="{REL_NS}"><p:sldIdLst><p:sldId id="256" r:id="b"/><p:sldId id="257" r:id="a"/></p:sldIdLst></p:presentation>"#
    );
    make_zip(
        &[
            ZipSpec::deflated(
                "_rels/.rels",
                rels3(&[("r", "officeDocument", "ppt/presentation.xml")]),
            ),
            ZipSpec::deflated("ppt/presentation.xml", presentation),
            ZipSpec::deflated(
                "ppt/_rels/presentation.xml.rels",
                rels3(&[
                    ("a", "slide", "slides/slide1.xml"),
                    ("b", "slide", "slides/slide2.xml"),
                ]),
            ),
            ZipSpec::deflated("ppt/slides/slide1.xml", slide("segunda", r#" show="0""#)),
            ZipSpec::deflated("ppt/slides/slide2.xml", slide("primera", "")),
            ZipSpec::deflated(
                "ppt/slides/_rels/slide2.xml.rels",
                rels3(&[("n", "notesSlide", "../notesSlides/notesSlide1.xml")]),
            ),
            ZipSpec::deflated("ppt/notesSlides/notesSlide1.xml", notes),
        ],
        &[],
    )
}

#[test]
fn docx_reads_blocks_tables_notes_headers_properties_and_truncates() {
    let td = TestDir::new("docx");
    let body = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr><w:r><w:t>Informe</w:t><w:tab/><w:t>año</w:t></w:r><w:del><w:r><w:delText>BORRADO</w:delText></w:r></w:del><w:r><w:instrText>PAGE</w:instrText></w:r></w:p><w:p><mc:AlternateContent><mc:Choice><w:r><w:t>una vez</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>una vez</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p><w:sdt><w:sdtContent><w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:sdtContent></w:sdt>"#.to_string();
    let note = format!(
        r#"<w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="separator"><w:p><w:r><w:t>sep</w:t></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>nota</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let header =
        format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Cabecera</w:t></w:r></w:p></w:hdr>"#);
    let core = r#"<cp:coreProperties xmlns:cp="urn:c" xmlns:dc="urn:d"><dc:title>T</dc:title></cp:coreProperties>"#;
    let extra: Vec<(&str, Vec<u8>)> = vec![
        ("word/footnotes.xml", note.into_bytes()),
        ("word/header1.xml", header.into_bytes()),
        ("docProps/core.xml", core.as_bytes().to_vec()),
    ];
    let path = td.write(
        "a.docx",
        make_docx(
            &body,
            &extra,
            &[
                ("r2", "footnotes", "footnotes.xml"),
                ("r3", "header", "header1.xml"),
            ],
        ),
    );
    let result = ok(&["office", s(&path)], &td.path, None);
    assert_eq!(result["format"], "docx");
    let data = &result["data"];
    assert_eq!(
        data["blocks"],
        json!([
            {"type": "paragraph", "text": "Informe\taño"},
            {"type": "paragraph", "text": "una vez"},
            {"type": "table", "rows": [["A", "B"]]}
        ])
    );
    assert_eq!(data["footnotes"][0]["text"], "nota");
    assert_eq!(data["headers"][0]["text"], "Cabecera");
    assert_eq!(data["properties"], json!({"title": "T"}));

    let trunk = td.write(
        "trunc.docx",
        make_docx(
            &format!(r#"<w:p><w:r><w:t>{}</w:t></w:r></w:p>"#, "x".repeat(1000)).repeat(20),
            &[],
            &[],
        ),
    );
    let truncated = ok(
        &["office", s(&trunk), "--max-chars", "1500"],
        &td.path,
        None,
    );
    assert_eq!(truncated["truncated"], true);
    assert!(serde_json::to_string(&truncated).unwrap().len() < 3000);
}

#[test]
fn docx_rejects_unsafe_xml_hostile_xml_relationships_and_inputs() {
    let td = TestDir::new("docx-safe");
    let bomb = r#"<?xml version="1.0"?><!DOCTYPE r [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]><r>&b;</r>"#;
    for (name, data) in [
        ("u8.docx", bomb.as_bytes().to_vec()),
        (
            "u16.docx",
            utf16le_bom(&bomb.replace(r#""1.0""#, r#""1.0" encoding="UTF-16""#)),
        ),
    ] {
        let path = td.write(
            name,
            make_zip(
                &[
                    ZipSpec::deflated(
                        "_rels/.rels",
                        rels3(&[("r", "officeDocument", "word/document.xml")]),
                    ),
                    ZipSpec::deflated("word/document.xml", data),
                ],
                &[],
            ),
        );
        let result = fail(&["office", s(&path)], 1, &td.path, None);
        assert_eq!(result["error"]["code"], "unsafe_xml");
    }

    let unclosed = td.write("unclosed.docx", make_docx("<w:p>", &[], &[]));
    assert_eq!(
        fail(&["office", s(&unclosed)], 1, &td.path, None)["error"]["code"],
        "invalid_xml"
    );
    let deep_body = format!("{}{}", "<w:sdt>".repeat(300), "</w:sdt>".repeat(300));
    let deep = td.write("deep.docx", make_docx(&deep_body, &[], &[]));
    assert_eq!(
        fail(&["office", s(&deep)], 4, &td.path, None)["error"]["code"],
        "limit_exceeded"
    );
    let many = td.write("many.docx", make_docx(&"<w:p/>".repeat(500), &[], &[]));
    assert_eq!(
        fail(
            &["office", s(&many), "--max-elements", "100"],
            4,
            &td.path,
            None
        )["error"]["code"],
        "limit_exceeded"
    );

    let extra_rel = td.write(
        "extra.docx",
        make_zip(
            &[
                ZipSpec::deflated(
                    "_rels/.rels",
                    rels3(&[("r", "officeDocument", "word/document.xml")]),
                ),
                ZipSpec::deflated(
                    "word/document.xml",
                    format!(r#"<w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#),
                ),
                ZipSpec::deflated(
                    "word/_rels/document.xml.rels",
                    rels(&[
                        (
                            "x",
                            "header",
                            "file:///etc/passwd",
                            r#" TargetMode="External""#,
                        ),
                        ("y", "footer", "../../../../etc/passwd", ""),
                    ]),
                ),
            ],
            &[],
        ),
    );
    let result = ok(&["office", s(&extra_rel)], &td.path, None);
    assert_eq!(result["data"]["headers"], json!([]));
    assert_eq!(result["data"]["footers"], json!([]));

    let ole = td.write(
        "old.doc",
        [
            &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1][..],
            &vec![0u8; 600][..],
        ]
        .concat(),
    );
    assert_eq!(
        fail(&["office", s(&ole)], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );
    let plain = td.write("plain.docx", "plain text");
    assert_eq!(
        fail(&["office", s(&plain)], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );
    let not_office = td.write("notoffice.zip", make_zip(&[ZipSpec::stored("a", "b")], &[]));
    assert_eq!(
        fail(&["office", s(&not_office)], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );
    let dup_rel = td.write(
        "duprels.docx",
        make_zip(
            &[
                ZipSpec::stored("_rels/.rels", rels3(&[])),
                ZipSpec::stored("_rels/.rels", rels3(&[])),
            ],
            &[],
        ),
    );
    assert_eq!(
        fail(&["office", s(&dup_rel)], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );
}

#[test]
fn xlsx_values_dates_styles_formulas_hidden_and_cell_limit() {
    let td = TestDir::new("xlsx");
    let path = td.write("a.xlsx", xlsx(false));
    let result = ok(&["office", s(&path)], &td.path, None);
    assert_eq!(result["format"], "xlsx");
    let sheets = result["data"]["sheets"].as_array().unwrap();
    let first = &sheets[0];
    let hidden = &sheets[1];
    assert_eq!(hidden["name"], "Oculta");
    assert_eq!(hidden["state"], "hidden");
    let cells = first["cells"].as_array().unwrap();
    let values: std::collections::HashMap<&str, (&str, Value)> = cells
        .iter()
        .map(|c| {
            (
                c["ref"].as_str().unwrap(),
                (c["type"].as_str().unwrap(), c["value"].clone()),
            )
        })
        .collect();
    assert_eq!(values["A1"], ("string", json!("simple")));
    assert_eq!(values["B1"], ("string", json!("rico")));
    assert_eq!(values["C1"], ("string", json!(" en línea ")));
    assert_eq!(values["D1"], ("boolean", json!(true)));
    assert_eq!(values["E1"], ("number", json!("12345678901234567890")));
    assert_eq!(values["F1"], ("date", json!("2023-03-15")));
    assert_eq!(values["G1"], ("date", json!("2023-03-15T12:00:00")));
    assert_eq!(values["H1"], ("number", json!("3")));
    assert_eq!(values["I1"], ("number", json!("1.5")));
    assert_eq!(values["J1"], ("error", json!("#DIV/0!")));
    let h1 = cells.iter().find(|c| c["ref"] == "H1").unwrap();
    assert_eq!(h1["formula"], "SUM(E1)");

    let path1904 = td.write("b.xlsx", xlsx(true));
    let result = ok(&["office", s(&path1904)], &td.path, None);
    let cells = result["data"]["sheets"][0]["cells"].as_array().unwrap();
    let f1 = cells.iter().find(|c| c["ref"] == "F1").unwrap();
    assert_eq!(f1["value"], "2027-03-16");

    let limited = ok(&["office", s(&path), "--max-cells", "3"], &td.path, None);
    assert_eq!(limited["truncated"], true);
    assert_eq!(
        limited["data"]["sheets"][0]["cells"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn pptx_preserves_order_notes_tables_and_hidden_slides() {
    let td = TestDir::new("pptx");
    let path = td.write("a.pptx", pptx());
    let result = ok(&["office", s(&path)], &td.path, None);
    assert_eq!(result["format"], "pptx");
    let slides = result["data"]["slides"].as_array().unwrap();
    assert_eq!(slides[0]["blocks"][0]["text"], "primera");
    assert_eq!(slides[0]["blocks"][1]["rows"], json!([["celda"]]));
    assert_eq!(
        slides[0]["notes"],
        json!([{"type": "paragraph", "text": "apunte"}])
    );
    assert_eq!(slides[1]["blocks"][0]["text"], "segunda");
    assert_eq!(slides[1]["hidden"], true);
}

#[test]
fn zip_list_flags_duplicates_budget_and_safe_reads() {
    let td = TestDir::new("zip");
    let mut entries = vec![
        ZipSpec::stored("../escape", "x"),
        ZipSpec::stored("/abs", "x"),
        ZipSpec::stored("C:\\win", "x"),
        ZipSpec::stored("dup", "1"),
        ZipSpec::stored("dup", "2"),
        ZipSpec::stored("dir/ok.txt", "hola"),
    ];
    entries[0].name = b"../escape".to_vec();
    ents_append_symlink(&mut entries);
    let path = td.write("a.zip", make_zip(&entries, &[]));
    let before: Vec<_> = fs::read_dir(&td.path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let result = ok(&["zip", "list", s(&path)], &td.path, None);
    let listed = result["data"]["entries"].as_array().unwrap();
    let flags: std::collections::HashMap<&str, Value> = listed
        .iter()
        .map(|e| (e["name"].as_str().unwrap(), e["flags"].clone()))
        .collect();
    assert_eq!(flags["../escape"], json!(["unsafe_path"]));
    assert_eq!(flags["/abs"], json!(["unsafe_path"]));
    assert_eq!(flags["C:\\win"], json!(["unsafe_path"]));
    assert_eq!(flags["dup"], json!(["duplicate"]));
    assert_eq!(flags["link"], json!(["symlink"]));
    assert_eq!(flags["dir/ok.txt"], json!([]));
    assert_eq!(
        listed.iter().find(|e| e["name"] == "dir/ok.txt").unwrap()["directory"],
        false
    );
    assert_eq!(result["warnings"].as_array().unwrap().len(), 2);
    assert_eq!(
        ok(&["zip", "read", s(&path), "../escape"], &td.path, None)["data"]["content"],
        "x"
    );
    let after: Vec<_> = fs::read_dir(&td.path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(before.len(), after.len());

    let many = td.write(
        "many.zip",
        make_zip(
            &(0..200)
                .map(|i| ZipSpec::stored(&format!("file-{i}"), ""))
                .collect::<Vec<_>>(),
            &[],
        ),
    );
    let limited = ok(
        &["zip", "list", s(&many), "--max-chars", "100"],
        &td.path,
        None,
    );
    assert_eq!(limited["truncated"], true);
    assert!(limited["data"]["entries"].as_array().unwrap().len() < 20);

    let reads = td.write(
        "r.zip",
        make_zip(
            &[
                ZipSpec::stored("t", "áéí".repeat(100)),
                ZipSpec::stored("b", (0u8..=255).collect::<Vec<u8>>()),
                ZipSpec::stored("bom", b"\xef\xbb\xbfabc"),
                ZipSpec::stored("nul", b"a\0b"),
                ZipSpec::stored("e", ""),
            ],
            &[],
        ),
    );
    assert_eq!(
        ok(&["zip", "read", s(&reads), "t"], &td.path, None)["data"]["content"],
        "áéí".repeat(100)
    );
    let short = ok(
        &["zip", "read", s(&reads), "t", "--max-chars", "5"],
        &td.path,
        None,
    );
    assert_eq!(short["data"]["content"], "áéíáé");
    assert_eq!(short["truncated"], true);
    let bin = ok(&["zip", "read", s(&reads), "b"], &td.path, None)["data"].clone();
    assert_eq!(bin["encoding"], "base64");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(bin["content"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, (0u8..=255).collect::<Vec<u8>>());
    assert_eq!(
        ok(&["zip", "read", s(&reads), "bom"], &td.path, None)["data"]["content"],
        "abc"
    );
    assert_eq!(
        ok(&["zip", "read", s(&reads), "nul"], &td.path, None)["data"]["encoding"],
        "base64"
    );
    assert_eq!(
        ok(&["zip", "read", s(&reads), "e"], &td.path, None)["data"]["content"],
        ""
    );
    assert_eq!(
        fail(&["zip", "read", s(&reads), "nope"], 1, &td.path, None)["error"]["code"],
        "not_found"
    );
    assert_eq!(
        fail(&["zip", "read", s(&path), "dup"], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );
}

fn ents_append_symlink(entries: &mut Vec<ZipSpec>) {
    entries.push(ZipSpec::stored("link", "/etc/passwd").external((0o120777u32) << 16));
}

#[test]
fn zip_bombs_budgets_corruption_and_unsupported_formats() {
    let td = TestDir::new("zip-safe");
    let bomb = td.write(
        "bomb.zip",
        make_zip(&[ZipSpec::deflated("z", vec![0u8; 20 << 20])], &[]),
    );
    let ratio = fail(&["zip", "read", s(&bomb), "z"], 4, &td.path, None);
    assert!(
        ratio["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ratio")
    );
    assert_eq!(
        fail(
            &[
                "zip",
                "read",
                s(&bomb),
                "z",
                "--max-ratio",
                "10000",
                "--max-member-bytes",
                "1000000",
            ],
            4,
            &td.path,
            None,
        )["error"]["code"],
        "limit_exceeded"
    );
    assert_eq!(
        fail(
            &[
                "zip",
                "read",
                s(&bomb),
                "z",
                "--max-ratio",
                "10000",
                "--max-total-bytes",
                "1000000",
            ],
            4,
            &td.path,
            None,
        )["error"]["code"],
        "limit_exceeded"
    );
    let many = td.write(
        "many.zip",
        make_zip(
            &(0..50)
                .map(|i| ZipSpec::stored(&i.to_string(), ""))
                .collect::<Vec<_>>(),
            &[],
        ),
    );
    assert_eq!(
        fail(
            &["zip", "list", s(&many), "--max-entries", "10"],
            4,
            &td.path,
            None,
        )["error"]["code"],
        "limit_exceeded"
    );
    assert_eq!(
        fail(
            &["zip", "list", s(&bomb), "--max-input-bytes", "100"],
            4,
            &td.path,
            None,
        )["error"]["code"],
        "limit_exceeded"
    );

    let mut lying = make_zip(&[ZipSpec::stored("z", vec![b'A'; 100_000])], &[]);
    for (sig, offset) in [
        (b"PK\x03\x04".as_slice(), 22usize),
        (b"PK\x01\x02".as_slice(), 24),
    ] {
        let at = lying.windows(4).position(|w| w == sig).unwrap() + offset;
        lying[at..at + 4].copy_from_slice(&10u32.to_le_bytes());
    }
    let lying_path = td.write("lying.zip", lying);
    assert_eq!(
        fail(&["zip", "read", s(&lying_path), "z"], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );

    let bzip = td.write(
        "bz.zip",
        make_zip(&[ZipSpec::stored("a", "a".repeat(100)).method(12)], &[]),
    );
    assert_eq!(
        fail(&["zip", "read", s(&bzip), "a"], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );
    let enc = make_zip(&[ZipSpec::stored("a", "secret")], &[]);
    let enc_path = td.write("enc.zip", enc);
    let mut enc_raw = fs::read(&enc_path).unwrap();
    let cd = enc_raw.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    enc_raw[cd + 8] |= 1;
    fs::write(&enc_path, enc_raw).unwrap();
    assert_eq!(
        fail(&["zip", "read", s(&enc_path), "a"], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );

    let crc_path = td.write(
        "crc.zip",
        make_zip(&[ZipSpec::stored("a", "hello world")], &[]),
    );
    let mut crc_raw = fs::read(&crc_path).unwrap();
    let pos = crc_raw.windows(5).position(|w| w == b"hello").unwrap();
    crc_raw[pos..pos + 5].copy_from_slice(b"jello");
    fs::write(&crc_path, crc_raw).unwrap();
    assert_eq!(
        fail(&["zip", "read", s(&crc_path), "a"], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );
    let nozip = td.write("no.zip", "nope");
    assert_eq!(
        fail(&["zip", "list", s(&nozip)], 1, &td.path, None)["error"]["code"],
        "invalid_archive"
    );

    let cp437 = td.write(
        "cp437.zip",
        make_zip(
            &[ZipSpec::stored("café.txt", "hola").raw_name(b"caf\x82.txt")],
            &[],
        ),
    );
    let listed = ok(&["zip", "list", s(&cp437)], &td.path, None);
    assert_eq!(listed["data"]["entries"][0]["name"], "café.txt");
    assert_eq!(
        ok(&["zip", "read", s(&cp437), "café.txt"], &td.path, None)["data"]["content"],
        "hola"
    );
}

#[test]
fn feed_rss_atom_rss1_sitemaps_gzip_and_item_limit() {
    let td = TestDir::new("feed");
    let rss = td.write(
        "rss.xml",
        r#"<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:media="urn:m"><channel><title>Noticias</title><link>https://e.es/</link><item><media:title>no</media:title><title>Uno</title><link>https://e.es/1</link><guid>g1</guid><pubDate>Mon, 07 Dec 2026 10:00:00 GMT</pubDate><dc:creator>Ana</dc:creator><content:encoded><![CDATA[<p>cuerpo</p>]]></content:encoded></item><item><title>Dos</title></item></channel></rss>"#,
    );
    let result = ok(&["feed", s(&rss), "--max-items", "1"], &td.path, None);
    assert_eq!(result["format"], "rss");
    assert_eq!(result["truncated"], true);
    assert_eq!(result["data"]["title"], "Noticias");
    assert_eq!(result["data"]["link"], "https://e.es/");
    assert_eq!(result["data"]["total_items"], 2);
    assert_eq!(
        result["data"]["items"],
        json!([{
            "title": "Uno",
            "link": "https://e.es/1",
            "id": "g1",
            "published": "Mon, 07 Dec 2026 10:00:00 GMT",
            "author": "Ana",
            "summary": "<p>cuerpo</p>"
        }])
    );

    let atom = td.write(
        "atom.xml",
        r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>F</title><entry><title>E</title><link rel="self" href="s"/><link href="https://e.es/a"/><id>i</id><updated>2026-12-01T00:00:00Z</updated><author><name>N</name></author><content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml">hi <b>you</b> there</div></content></entry></feed>"#,
    );
    let result = ok(&["feed", s(&atom)], &td.path, None);
    assert_eq!(result["format"], "atom");
    assert_eq!(
        result["data"]["items"][0],
        json!({
            "title": "E",
            "link": "https://e.es/a",
            "id": "i",
            "updated": "2026-12-01T00:00:00Z",
            "author": "N",
            "summary": "hi you there"
        })
    );

    let rss1 = td.write(
        "rss1.xml",
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/"><channel><title>C</title></channel><item><title>I</title><link>l</link></item></rdf:RDF>"#,
    );
    let result = ok(&["feed", s(&rss1)], &td.path, None);
    assert_eq!(result["format"], "rss1");
    assert_eq!(result["data"]["items"][0]["title"], "I");

    let ns = r#"xmlns="http://www.sitemaps.org/schemas/sitemap/0.9""#;
    let urlset = format!(
        r#"<urlset {ns} xmlns:image="urn:i"><url><image:image><image:loc>no</image:loc></image:image><loc>https://e.es/a</loc><lastmod>2026-01-01</lastmod></url></urlset>"#
    );
    let gz = td.write("sitemap.xml.gz", make_gzip(urlset.as_bytes()));
    let result = ok(&["feed", s(&gz)], &td.path, None);
    assert_eq!(result["format"], "sitemap");
    assert_eq!(
        result["data"]["items"],
        json!([{"loc": "https://e.es/a", "lastmod": "2026-01-01"}])
    );
    let index = td.write(
        "index.xml",
        format!(r#"<sitemapindex {ns}><sitemap><loc>x</loc></sitemap></sitemapindex>"#),
    );
    assert_eq!(
        ok(&["feed", s(&index)], &td.path, None)["format"],
        "sitemap_index"
    );
}

#[test]
fn feed_rejects_xxe_bad_gzip_unsupported_and_limits() {
    let td = TestDir::new("feed-safe");
    let secret = td.write("secret", "TOPSECRET");
    let xxe = td.write(
        "xxe.xml",
        format!(
            r#"<!DOCTYPE rss [<!ENTITY x SYSTEM "file://{}">]><rss>&x;</rss>"#,
            s(&secret)
        ),
    );
    let raw = invoke(&["feed", s(&xxe)], &td.path, None);
    assert_eq!(raw.code, Some(1));
    assert_eq!(raw.body.unwrap()["error"]["code"], "unsafe_xml");
    assert!(!String::from_utf8_lossy(&raw.stdout).contains("TOPSECRET"));
    let html = td.write("h.xml", "<html/>");
    assert_eq!(
        fail(&["feed", s(&html)], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );
    let empty = td.write("e.xml", "");
    assert_eq!(
        fail(&["feed", s(&empty)], 1, &td.path, None)["error"]["code"],
        "invalid_xml"
    );
    let mut bomb_data = b"<rss>".to_vec();
    bomb_data.extend(std::iter::repeat_n(b' ', 5 << 20));
    bomb_data.extend_from_slice(b"</rss>");
    let bomb = td.write("b.gz", make_gzip(&bomb_data));
    assert_eq!(
        fail(
            &["feed", s(&bomb), "--max-member-bytes", "100000"],
            4,
            &td.path,
            None,
        )["error"]["code"],
        "limit_exceeded"
    );
    let bad = td.write("t.gz", b"\x1f\x8b garbage");
    assert_eq!(
        fail(&["feed", s(&bad)], 1, &td.path, None)["error"]["code"],
        "invalid_input"
    );
    let no_channel = td.write("nochannel.xml", "<rss/>");
    assert_eq!(
        fail(&["feed", s(&no_channel)], 1, &td.path, None)["error"]["code"],
        "invalid_document"
    );
}

#[test]
fn paths_only_regular_local_files_and_root_confinement() {
    let td = TestDir::new("paths");
    assert_eq!(
        fail(&["feed", "https://example.com/feed.xml"], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );
    assert_eq!(
        fail(&["feed", "file:///etc/passwd"], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );
    assert_eq!(
        fail(&["feed", s(&td.path)], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );
    assert_eq!(
        fail(&["feed", "/dev/zero"], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );
    let missing = td.path.join("missing");
    assert_eq!(
        fail(&["feed", s(&missing)], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );
    let fifo_path = td.path.join("fifo");
    let c_path = std::ffi::CString::new(fifo_path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    assert_eq!(
        fail(&["feed", s(&fifo_path)], 1, &td.path, None)["error"]["code"],
        "path_denied"
    );

    let root = td.path.join("root");
    let outside = td.write("outside.xml", "<urlset/>");
    let inside = td.write("root/sub/in.xml", "<urlset/>");
    symlink(&outside, root.join("file-link")).unwrap();
    symlink(&td.path, root.join("dir-link")).unwrap();
    ok(&["feed", "sub/in.xml", "--root", s(&root)], &td.path, None);
    ok(&["feed", s(&inside), "--root", s(&root)], &td.path, None);
    for bad in [
        "../outside.xml".to_string(),
        s(&outside).to_string(),
        "file-link".to_string(),
        "dir-link/outside.xml".to_string(),
        ".".to_string(),
    ] {
        let result = fail(&["feed", &bad, "--root", s(&root)], 1, &td.path, None);
        assert_eq!(result["error"]["code"], "path_denied", "{bad}");
    }
    let alias = td.path.join("root-alias");
    symlink(&root, &alias).unwrap();
    let alias_file = alias.join("sub/in.xml");
    ok(
        &["feed", s(&alias_file), "--root", s(&alias)],
        &td.path,
        None,
    );
}

#[test]
fn cli_usage_errors_are_json_and_help_is_plain() {
    let td = TestDir::new("cli");
    let unknown = fail(&["doctor", "--dpi", "200"], 2, &td.path, None);
    assert_eq!(
        unknown["error"]["message"],
        "unrecognized arguments: --dpi 200"
    );
    for args in [
        vec![],
        vec!["nope"],
        vec!["feed"],
        vec!["feed", "x", "--timeout", "0"],
        vec!["ocr", "x", "--lang", "../eng"],
    ] {
        let result = fail(&args, 2, &td.path, None);
        assert_eq!(result["error"]["code"], "usage");
    }
    for args in [
        vec!["--help"],
        vec!["zip", "--help"],
        vec!["office", "--help"],
        vec!["zip", "list", "--help"],
        vec!["zip", "read", "--help"],
        vec!["feed", "--help"],
        vec!["ocr", "--help"],
        vec!["doctor", "--help"],
    ] {
        let out = raw_output(&args, &td.path, None);
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stderr.is_empty());
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: pirgano-documents"));
    }
}

#[test]
fn parent_memory_limit_is_graceful() {
    let td = TestDir::new("memory");
    let path = td.write("a.xml", "<urlset><url><loc>x</loc></url></urlset>");
    let limited = fail(
        &["feed", s(&path), "--max-memory-mib", "1"],
        4,
        &td.path,
        None,
    );
    assert_eq!(limited["error"]["code"], "limit_exceeded");
    let doctor = ok(
        &["doctor", "--max-memory-mib", "1"],
        &td.path,
        Some(&[("PATH", s(&td.path))]),
    );
    assert_eq!(doctor["data"]["ocr_images"], false);
}

#[test]
fn memory_limit_applies_during_expansion() {
    use std::io::Write;
    let td = TestDir::new("compressed-feed");
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(b"<urlset>").unwrap();
    gzip.write_all(&b"<url><loc>x</loc></url>".repeat(120_000))
        .unwrap();
    gzip.write_all(b"</urlset>").unwrap();
    let path = td.write("feed.gz", gzip.finish().unwrap());
    // The compressed input fits easily. Materializing all its XML nodes does not.
    let limited = fail(
        &["feed", s(&path), "--max-memory-mib", "24"],
        4,
        &td.path,
        None,
    );
    assert_eq!(limited["error"]["code"], "limit_exceeded");
    let tiny = td.write("tiny.xml", "<urlset><url><loc>x</loc></url></urlset>");
    let small = ok(
        &["feed", s(&tiny), "--max-memory-mib", "24"],
        &td.path,
        None,
    );
    assert_eq!(small["data"]["total_items"], 1);
}
