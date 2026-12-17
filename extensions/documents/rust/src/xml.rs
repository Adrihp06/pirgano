use crate::control::check_control;
use crate::error::{Failure, Result};
use crate::util::py_strip_string;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;
use regex::Regex;
use std::sync::LazyLock;

const MAX_XML_DEPTH: usize = 200;

#[derive(Clone, Debug)]
pub struct Element {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: Option<String>,
    pub children: Vec<Element>,
    pub tail: Option<String>,
}

impl Element {
    fn new(tag: String, attrs: Vec<(String, String)>) -> Self {
        Self {
            tag,
            attrs,
            text: None,
            children: Vec::new(),
            tail: None,
        }
    }
}

fn xml_error(msg: impl Into<String>) -> Failure {
    Failure::new("invalid_xml", format!("malformed XML: {}", msg.into()))
}

fn append_text_chunk(target: &mut Option<String>, chunk: &str) {
    match target {
        Some(existing) => existing.push_str(chunk),
        None => *target = Some(chunk.to_string()),
    }
}

fn push_text(stack: &mut [Element], chunk: &str) {
    if let Some(top) = stack.last_mut() {
        if top.children.is_empty() {
            append_text_chunk(&mut top.text, chunk);
        } else if let Some(last) = top.children.last_mut() {
            append_text_chunk(&mut last.tail, chunk);
        } else {
            append_text_chunk(&mut top.text, chunk);
        }
    }
}

static ENCODING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"encoding\s*=\s*["']([^"']+)["']"#).expect("valid encoding regex")
});

fn decode_utf8(bytes: &[u8]) -> std::result::Result<String, Failure> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_string()),
        Err(_) => Err(xml_error("invalid UTF-8")),
    }
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> std::result::Result<String, Failure> {
    if !bytes.len().is_multiple_of(2) {
        return Err(xml_error("truncated UTF-16 input"));
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i < bytes.len() {
        let pair = [bytes[i], bytes[i + 1]];
        units.push(if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        });
        i += 2;
    }
    String::from_utf16(&units).map_err(|_| xml_error("invalid UTF-16"))
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn decode_with_label(label: &str, bytes: &[u8]) -> std::result::Result<String, Failure> {
    let lower = label.trim().to_ascii_lowercase();
    match lower.as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" => decode_utf8(bytes),
        "us-ascii" | "ascii" | "iso646-us" => {
            if bytes.iter().any(|&b| b >= 0x80) {
                return Err(xml_error("invalid US-ASCII"));
            }
            decode_utf8(bytes)
        }
        "iso-8859-1" | "iso8859-1" | "iso_8859-1" | "latin-1" | "latin1" | "l1" | "cp819" => {
            Ok(decode_latin1(bytes))
        }
        "utf-16" | "utf-16le" | "utf-16be" | "utf16" | "unicode" => Err(xml_error(
            "encoding specified in XML declaration is incorrect",
        )),
        _ => {
            if let Some(encoding) = encoding_rs::Encoding::for_label(lower.as_bytes()) {
                match encoding.decode_without_bom_handling_and_without_replacement(bytes) {
                    Some(text) => Ok(text.into_owned()),
                    None => Err(xml_error(format!("cannot decode input using {label}"))),
                }
            } else {
                Err(xml_error(format!("unknown encoding: {label}")))
            }
        }
    }
}

fn declared_encoding(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(b"<?xml") {
        return None;
    }
    let window_len = bytes.len().min(2048);
    let window = &bytes[..window_len];
    let end_pos = window.windows(2).position(|w| w == b"?>")?;
    let decl = &window[..end_pos];
    if !decl.iter().all(|&b| b < 0x80) {
        return None;
    }
    let decl_str = std::str::from_utf8(decl).ok()?;
    ENCODING_RE
        .captures(decl_str)
        .and_then(|cap| cap.get(1).map(|m| m.as_str().to_string()))
}

fn decode_xml(data: &[u8]) -> Result<String> {
    if data.starts_with(&[0xef, 0xbb, 0xbf]) {
        return decode_utf8(&data[3..]);
    }
    if data.starts_with(&[0xff, 0xfe, 0x00, 0x00]) {
        return Err(xml_error("unsupported UTF-32 encoding"));
    }
    if data.starts_with(&[0xff, 0xfe]) {
        return decode_utf16(&data[2..], false);
    }
    if data.starts_with(&[0xfe, 0xff]) {
        return decode_utf16(&data[2..], true);
    }
    if data.starts_with(&[0x00, b'<', 0x00, b'?']) {
        return decode_utf16(data, true);
    }
    if data.starts_with(&[b'<', 0x00, b'?', 0x00]) {
        return decode_utf16(data, false);
    }
    if let Some(label) = declared_encoding(data) {
        return decode_with_label(&label, data);
    }
    decode_utf8(data)
}

fn normalize_and_validate(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let c = if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            '\n'
        } else {
            c
        };
        let code = c as u32;
        let allowed = code == 0x9
            || code == 0xa
            || code == 0xd
            || (0x20..=0xd7ff).contains(&code)
            || (0xe000..=0xfffd).contains(&code)
            || (0x10000..=0x10ffff).contains(&code);
        if !allowed {
            return Err(xml_error(format!("illegal character 0x{code:x}")));
        }
        out.push(c);
    }
    Ok(out)
}

fn resolved_name(result: ResolveResult, local: &[u8]) -> Result<String> {
    let local_str = std::str::from_utf8(local).map_err(|_| xml_error("invalid UTF-8 name"))?;
    match result {
        ResolveResult::Unbound => Ok(local_str.to_string()),
        ResolveResult::Bound(ns) => {
            let ns_str =
                std::str::from_utf8(ns.0).map_err(|_| xml_error("invalid UTF-8 namespace"))?;
            Ok(format!("{{{ns_str}}}{local_str}"))
        }
        ResolveResult::Unknown(prefix) => {
            let p = String::from_utf8_lossy(&prefix);
            Err(xml_error(format!("unbound prefix {p:?}")))
        }
    }
}

fn attr_value(raw: &[u8]) -> Result<String> {
    let raw_str = std::str::from_utf8(raw).map_err(|_| xml_error("invalid UTF-8 attribute"))?;
    if raw_str.contains('<') {
        return Err(xml_error("unescaped '<' in attribute value"));
    }
    let mut normalized = String::with_capacity(raw_str.len());
    for c in raw_str.chars() {
        match c {
            '\t' | '\n' | '\r' => normalized.push(' '),
            other => normalized.push(other),
        }
    }
    match quick_xml::escape::unescape(&normalized) {
        Ok(value) => Ok(value.into_owned()),
        Err(err) => Err(xml_error(format!("attribute value: {err}"))),
    }
}

fn build_element(
    reader: &NsReader<&[u8]>,
    start: &BytesStart,
) -> Result<(String, Vec<(String, String)>)> {
    let (resolve, local) = reader.resolve_element(start.name());
    let tag = resolved_name(resolve, local.as_ref())?;
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in start.attributes() {
        let attr = match item {
            Ok(a) => a,
            Err(err) => return Err(xml_error(format!("attributes: {err}"))),
        };
        let key_bytes = attr.key.as_ref();
        if key_bytes == b"xmlns" || key_bytes.starts_with(b"xmlns:") {
            continue;
        }
        let (resolve, local) = reader.resolve_attribute(attr.key);
        let key = resolved_name(resolve, local.as_ref())?;
        let value = attr_value(attr.value.as_ref())?;
        if seen.iter().any(|k| k == &key) {
            return Err(xml_error(format!("duplicate attribute {key}")));
        }
        seen.push(key.clone());
        attrs.push((key, value));
    }
    Ok((tag, attrs))
}

fn attach(stack: &mut [Element], completed: Element, root: &mut Option<Element>) -> Result<()> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(completed);
        Ok(())
    } else if root.is_some() {
        Err(xml_error("junk after document element"))
    } else {
        *root = Some(completed);
        Ok(())
    }
}

pub fn parse_xml(data: &[u8], max_elements: i64) -> Result<Element> {
    let decoded = decode_xml(data)?;
    let text = normalize_and_validate(&decoded)?;
    let mut reader = NsReader::from_str(&text);
    reader.config_mut().check_comments = true;
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut count: i64 = 0;
    let mut events: u64 = 0;
    loop {
        events += 1;
        if events.is_multiple_of(512) {
            check_control()?;
        }
        let event_start = reader.buffer_position() as usize;
        let event = match reader.read_event() {
            Ok(ev) => ev,
            Err(err) => return Err(xml_error(err.to_string())),
        };
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(start) => {
                let (tag, attrs) = build_element(&reader, &start)?;
                let depth = stack.len() + 1;
                count += 1 + (attrs.len() as i64) / 8;
                if depth > MAX_XML_DEPTH {
                    return Err(Failure::limit(format!(
                        "XML is nested deeper than {MAX_XML_DEPTH}"
                    )));
                }
                if count > max_elements {
                    return Err(Failure::limit(format!(
                        "XML has more than {max_elements} elements"
                    )));
                }
                if stack.is_empty() && root.is_some() {
                    return Err(xml_error("junk after document element"));
                }
                stack.push(Element::new(tag, attrs));
            }
            Event::Empty(start) => {
                let (tag, attrs) = build_element(&reader, &start)?;
                let depth = stack.len() + 1;
                count += 1 + (attrs.len() as i64) / 8;
                if depth > MAX_XML_DEPTH {
                    return Err(Failure::limit(format!(
                        "XML is nested deeper than {MAX_XML_DEPTH}"
                    )));
                }
                if count > max_elements {
                    return Err(Failure::limit(format!(
                        "XML has more than {max_elements} elements"
                    )));
                }
                if stack.is_empty() && root.is_some() {
                    return Err(xml_error("junk after document element"));
                }
                let element = Element::new(tag, attrs);
                attach(&mut stack, element, &mut root)?;
            }
            Event::End(_) => {
                let finished = match stack.pop() {
                    Some(el) => el,
                    None => return Err(xml_error("unexpected closing tag")),
                };
                attach(&mut stack, finished, &mut root)?;
            }
            Event::Text(t) => {
                let text_chunk = match t.unescape() {
                    Ok(v) => v.into_owned(),
                    Err(err) => return Err(xml_error(format!("text: {err}"))),
                };
                if stack.is_empty() {
                    if !text_chunk
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
                    {
                        return Err(xml_error("junk outside document element"));
                    }
                } else {
                    push_text(&mut stack, &text_chunk);
                }
            }
            Event::CData(cdata) => {
                let chunk = match cdata.decode() {
                    Ok(v) => v.into_owned(),
                    Err(err) => return Err(xml_error(format!("cdata: {err}"))),
                };
                if stack.is_empty() {
                    return Err(xml_error("CDATA outside document element"));
                }
                push_text(&mut stack, &chunk);
            }
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) => {}
            Event::DocType(_) => {
                let raw = text.get(event_start..event_end).unwrap_or("");
                if stack.is_empty() && root.is_none() && raw.starts_with("<!DOCTYPE") {
                    return Err(Failure::new(
                        "unsafe_xml",
                        "XML with a DOCTYPE or entity declaration is rejected",
                    ));
                }
                return Err(xml_error("DOCTYPE is not valid here"));
            }
            Event::Eof => {
                if !stack.is_empty() {
                    return Err(xml_error("unclosed element"));
                }
                let found = root.ok_or_else(|| xml_error("no element found"))?;
                return Ok(found);
            }
        }
    }
}

pub fn local(tag: &str) -> &str {
    match tag.rsplit_once('}') {
        Some((_, local)) => local,
        None => tag,
    }
}

pub fn get_attr<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

pub fn attribute<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    if let Some(value) = get_attr(element, name) {
        return Some(value);
    }
    for (key, value) in &element.attrs {
        if local(key) == name {
            return Some(value.as_str());
        }
    }
    None
}

pub fn relation_id(element: &Element) -> Option<&str> {
    for (key, value) in &element.attrs {
        if key.ends_with("/relationships}id") {
            return Some(value.as_str());
        }
    }
    None
}

pub fn child<'a>(element: &'a Element, names: &[&str]) -> Option<&'a Element> {
    let local_name = local(&element.tag);
    let own = &element.tag[..element.tag.len() - local_name.len()];
    for name in names {
        let target = if name.starts_with('{') {
            (*name).to_string()
        } else {
            format!("{own}{name}")
        };
        if let Some(found) = element.children.iter().find(|c| c.tag == target) {
            return Some(found);
        }
    }
    None
}

fn iterate_into<'a>(node: &'a Element, name: &str, out: &mut Vec<&'a Element>) {
    if local(&node.tag) == name {
        out.push(node);
    }
    for child in &node.children {
        iterate_into(child, name, out);
    }
}

pub fn iterate<'a>(element: &'a Element, name: &str) -> Vec<&'a Element> {
    let mut out = Vec::new();
    iterate_into(element, name, &mut out);
    out
}

pub fn itertext(element: &Element) -> String {
    let mut out = String::new();
    fn walk(node: &Element, out: &mut String) {
        if let Some(text) = &node.text {
            out.push_str(text);
        }
        for child in &node.children {
            walk(child, out);
            if let Some(tail) = &child.tail {
                out.push_str(tail);
            }
        }
    }
    walk(element, &mut out);
    out
}

pub fn text_of(element: Option<&Element>) -> Option<String> {
    let el = element?;
    let text = py_strip_string(&itertext(el));
    if text.is_empty() { None } else { Some(text) }
}

pub fn element_count(element: &Element) -> i64 {
    let mut count = 1i64;
    for child in &element.children {
        count += element_count(child);
    }
    count
}

pub fn raw_text(element: &Element) -> Option<&str> {
    element.text.as_deref()
}
