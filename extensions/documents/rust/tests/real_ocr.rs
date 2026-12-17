//! Optional end-to-end checks with caller-provided models. No downloads.
mod common;
use common::*;
use flate2::{Compression, write::ZlibEncoder};
use std::{io::Write, path::Path, process::Command};

fn path(file: &Path) -> &str {
    file.to_str().unwrap()
}
fn pdf(objects: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n".to_vec();
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj", i + 1).unwrap();
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    let size = objects.len() + 1;
    writeln!(out, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        out,
        "trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    out
}
fn stream(attrs: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<<{attrs}/Length {}>>stream\n", data.len()).into_bytes();
    v.extend(data);
    v.extend(b"\nendstream");
    v
}
const ROOT: &[u8] = b"<</Type/Catalog/Pages 2 0 R>>";
fn render(td: &TestDir, lines: &[&str], flag: &str, extension: &str) -> std::path::PathBuf {
    let mut content = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        writeln!(content, "BT /F 28 Tf 40 {} Td ({line}) Tj ET", 230 - i * 60).unwrap();
    }
    let latin: Vec<u8> = String::from_utf8(content)
        .unwrap()
        .chars()
        .map(|x| u8::try_from(x).unwrap())
        .collect();
    let source=td.write("src.pdf",pdf(vec![ROOT.to_vec(),
        b"<</Type/Pages/Kids[4 0 R]/Count 1>>".to_vec(),
        b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 300]/Resources<</Font<</F 3 0 R>>>>/Contents 5 0 R>>".to_vec(),
        stream("",&latin)]));
    assert!(
        Command::new("pdftoppm")
            .current_dir(&td.path)
            .args(["-r", "150", "-singlefile", flag, path(&source), "img"])
            .status()
            .unwrap()
            .success()
    );
    td.path.join(format!("img.{extension}"))
}
#[test]
#[ignore = "requires local OCR and Poppler"]
fn images() {
    let td = TestDir::new("read-images");
    for (flag, ext, kind) in [
        ("-png", "png", "png"),
        ("-jpeg", "jpg", "jpg"),
        ("-tiff", "tif", "tif"),
        ("-gray", "pgm", "pnm"),
    ] {
        let file = render(
            &td,
            &["Pirgano reads scanned pages", "Invoice 48213"],
            flag,
            ext,
        );
        let doc = ok(&["ocr", path(&file)], &td.path, None);
        assert_eq!(doc["format"], kind);
        let text = doc["data"]["pages"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("Pirgano reads scanned pages") && text.contains("48213"),
            "{ext}: {text}"
        );
    }
}
#[test]
#[ignore = "requires local OCR and Poppler"]
fn spanish() {
    let td = TestDir::new("spanish");
    let file = render(&td, &["El camión pequeño llegó mañana"], "-png", "png");
    let doc = ok(&["ocr", path(&file), "--lang", "spa"], &td.path, None);
    assert!(
        doc["data"]["pages"][0]["text"]
            .as_str()
            .unwrap()
            .contains("camión pequeño llegó mañana"),
        "{doc}"
    );
}
#[test]
#[ignore = "requires local OCR and Poppler"]
fn scanned_pdf() {
    let td = TestDir::new("scanned");
    let mut objects = vec![
        ROOT.to_vec(),
        b"<</Type/Pages/Kids[3 0 R 6 0 R 9 0 R]/Count 3>>".to_vec(),
    ];
    for label in [
        "First page alpha",
        "Second page bravo",
        "Third page charlie",
    ] {
        let bytes = std::fs::read(render(&td, &[label], "-gray", "pgm")).unwrap();
        let mut pgm = bytes.splitn(4, |c| *c == b'\n');
        assert_eq!(pgm.next().unwrap(), b"P5");
        let (w, h) = std::str::from_utf8(pgm.next().unwrap())
            .unwrap()
            .split_once(' ')
            .unwrap();
        assert_eq!(pgm.next().unwrap(), b"255");
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(pgm.next().unwrap()).unwrap();
        let n = objects.len() + 1;
        objects.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 300]/Resources<</XObject<</I {} 0 R>>>>/Contents {} 0 R>>",n+1,n+2).into_bytes());
        objects.push(stream(&format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/ColorSpace/DeviceGray/BitsPerComponent 8/Filter/FlateDecode"),&encoder.finish().unwrap()));
        objects.push(stream("", b"q 612 0 0 300 0 0 cm /I Do Q"));
    }
    let file = td.write("scan.pdf", pdf(objects));
    for (flag, arg, expected, cut) in [
        ("--max-pages", "2", vec![(1, "alpha"), (2, "bravo")], true),
        ("--first-page", "3", vec![(3, "charlie")], false),
    ] {
        let doc = ok(&["ocr", path(&file), flag, arg], &td.path, None);
        assert_eq!(doc["truncated"], cut);
        let pages = doc["data"]["pages"].as_array().unwrap();
        assert_eq!(expected.len(), pages.len());
        for (page, (n, label)) in pages.iter().zip(expected) {
            assert_eq!(page["page"], n);
            assert!(page["text"].as_str().unwrap().contains(label), "{page}");
        }
    }
    assert_eq!(
        fail(
            &["ocr", path(&file), "--first-page", "4"],
            2,
            &td.path,
            None
        )["error"]["code"],
        "usage"
    );
}
#[test]
#[ignore = "requires local OCR and Poppler"]
fn file_list_rejected() {
    let td = TestDir::new("file-list");
    let secret = render(&td, &["TOPSECRET WORDS"], "-png", "png");
    let trap = td.write("trap.png", path(&secret));
    assert_eq!(
        fail(&["ocr", path(&trap)], 1, &td.path, None)["error"]["code"],
        "unsupported_format"
    );
}
#[test]
#[ignore = "requires local OCR and Poppler"]
fn broken_inputs() {
    let td = TestDir::new("bad-input");
    for (name, data) in [
        ("bad.pdf", b"%PDF-1.4\nnothing".as_slice()),
        ("bad.png", b"\x89PNG\r\n\x1a\njunk"),
    ] {
        let file = td.write(name, data);
        assert_eq!(
            fail(&["ocr", path(&file)], 5, &td.path, None)["error"]["code"],
            "tool_failed"
        );
    }
}
