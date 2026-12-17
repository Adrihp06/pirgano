use crate::cli::Options;
use crate::error::{Failure, Result};
use crate::input::read_whole;
use crate::util::{py_len, py_repr_option, py_repr_str, py_strip_string};
use crate::xml::{
    Element, attribute, element_count, get_attr, iterate, local, parse_xml, raw_text, relation_id,
};
use crate::zip::{Archive, unsafe_name};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const BUILTIN_DATE_FORMATS: [u64; 11] = [14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 47];

static FORMAT_CLEAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""[^"]*"|\\.|_.|\*."#).expect("valid format regex"));
static BRACKET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^]]*\]").expect("valid bracket regex"));

struct Relations {
    entries: Vec<(Option<String>, (String, String))>,
}

impl Relations {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn insert(&mut self, key: Option<String>, value: (String, String)) {
        if let Some(existing) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            existing.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    fn get(&self, key: Option<&str>) -> Option<&(String, String)> {
        self.entries
            .iter()
            .find(|(k, _)| k.as_deref() == key)
            .map(|(_, value)| value)
    }

    fn values(&self) -> Vec<&(String, String)> {
        self.entries.iter().map(|(_, value)| value).collect()
    }
}

pub struct Package<'a> {
    pub archive: Archive<'a>,
    pub elements: i64,
    max_elements: i64,
}

impl<'a> Package<'a> {
    pub fn new(archive: Archive<'a>, max_elements: i64) -> Self {
        Self {
            archive,
            elements: 0,
            max_elements,
        }
    }

    fn xml(&mut self, part: &str) -> Result<Element> {
        let data = self.archive.read(part)?;
        let remaining = self.max_elements - self.elements;
        let root = parse_xml(&data, remaining)?;
        self.elements += element_count(&root);
        Ok(root)
    }

    fn relations(&mut self, part: &str) -> Result<Relations> {
        let (directory, base) = match part.rfind('/') {
            Some(i) => (part[..=i].to_string(), part[i + 1..].to_string()),
            None => (String::new(), part.to_string()),
        };
        let rels_name = posix_join(&posix_join(&directory, "_rels"), &format!("{base}.rels"));
        if !self.archive.has(&rels_name) {
            return Ok(Relations::new());
        }
        let root = self.xml(&rels_name)?;
        let mut found = Relations::new();
        for rel in iterate(&root, "Relationship") {
            let target_raw = get_attr(rel, "Target").unwrap_or("");
            if get_attr(rel, "TargetMode") == Some("External") || target_raw.is_empty() {
                continue;
            }
            let target = if target_raw.starts_with('/') {
                posix_normpath(target_raw.trim_start_matches('/'))
            } else {
                posix_normpath(&posix_join(&directory, target_raw))
            };
            if unsafe_name(&target) {
                continue;
            }
            let rel_type = get_attr(rel, "Type").unwrap_or("");
            let suffix = rel_type
                .rsplit_once('/')
                .map(|(_, last)| last)
                .unwrap_or(rel_type)
                .to_string();
            let id = get_attr(rel, "Id").map(|v| v.to_string());
            found.insert(id, (suffix, target));
        }
        Ok(found)
    }

    fn properties(&mut self) -> Result<Value> {
        let mut map = Map::new();
        if !self.archive.has("docProps/core.xml") {
            return Ok(Value::Object(map));
        }
        let wanted = [
            "title",
            "subject",
            "creator",
            "description",
            "created",
            "modified",
        ];
        let root = self.xml("docProps/core.xml")?;
        fn walk(node: &Element, wanted: &[&str], map: &mut Map<String, Value>) {
            let name = local(&node.tag);
            if wanted.contains(&name)
                && let Some(text) = &node.text
            {
                let stripped = py_strip_string(text);
                if !stripped.is_empty() {
                    map.insert(name.to_string(), Value::String(stripped));
                }
            }
            for ch in &node.children {
                walk(ch, wanted, map);
            }
        }
        walk(&root, &wanted, &mut map);
        Ok(Value::Object(map))
    }
}

fn posix_join(a: &str, b: &str) -> String {
    if b.starts_with('/') {
        return b.to_string();
    }
    if a.is_empty() {
        return b.to_string();
    }
    if a.ends_with('/') {
        return format!("{a}{b}");
    }
    format!("{a}/{b}")
}

fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let leading = path.bytes().take_while(|&b| b == b'/').count();
    let absolute = leading > 0;
    let double = leading == 2;
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if let Some(last) = parts.last()
                && *last != ".."
            {
                parts.pop();
                continue;
            }
            if !absolute {
                parts.push("..");
            }
        } else {
            parts.push(part);
        }
    }
    if absolute {
        let prefix = if double { "//" } else { "/" };
        if parts.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}{}", parts.join("/"))
        }
    } else if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

pub fn inline_text(element: &Element, trim: bool) -> String {
    fn walk(node: &Element, is_root: bool, out: &mut String) {
        let name = local(&node.tag);
        if matches!(name, "Fallback" | "delText" | "instrText" | "rPh") || name.ends_with("Pr") {
            return;
        }
        if name == "fld" && attribute(node, "type") == Some("slidenum") {
            return;
        }
        if name == "t" {
            if let Some(text) = &node.text {
                out.push_str(text);
            }
        } else if name == "tab" {
            out.push('\t');
        } else if name == "br" || name == "cr" {
            out.push('\n');
        } else if name == "noBreakHyphen" {
            out.push('-');
        }
        if name == "p" && !is_root && !out.is_empty() {
            out.push('\n');
        }
        for ch in &node.children {
            walk(ch, false, out);
        }
    }
    let mut out = String::new();
    walk(element, true, &mut out);
    if trim { py_strip_string(&out) } else { out }
}

pub fn blocks(element: &Element) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    fn walk(node: &Element, found: &mut Vec<Value>) {
        for ch in &node.children {
            let name = local(&ch.tag);
            if name == "Fallback" || name.ends_with("Pr") {
                continue;
            }
            if name == "p" {
                let text = inline_text(ch, true);
                if !text.is_empty() {
                    let mut obj = Map::new();
                    obj.insert("type".into(), Value::String("paragraph".into()));
                    obj.insert("text".into(), Value::String(text));
                    found.push(Value::Object(obj));
                }
            } else if name == "tbl" {
                let mut rows: Vec<Value> = Vec::new();
                for row in iterate(ch, "tr") {
                    let mut cells: Vec<Value> = Vec::new();
                    for cell in &row.children {
                        if local(&cell.tag) == "tc" {
                            cells.push(Value::String(inline_text(cell, true)));
                        }
                    }
                    rows.push(Value::Array(cells));
                }
                let mut obj = Map::new();
                obj.insert("type".into(), Value::String("table".into()));
                obj.insert("rows".into(), Value::Array(rows));
                found.push(Value::Object(obj));
            } else {
                walk(ch, found);
            }
        }
    }
    walk(element, &mut found);
    found
}

fn plural_key(kind: &str) -> Option<&'static str> {
    match kind {
        "header" => Some("headers"),
        "footer" => Some("footers"),
        "footnotes" => Some("footnotes"),
        "endnotes" => Some("endnotes"),
        "comments" => Some("comments"),
        _ => None,
    }
}

fn read_docx(
    package: &mut Package,
    part: &str,
    root: &Element,
) -> Result<(Map<String, Value>, Vec<String>)> {
    let mut data = Map::new();
    data.insert("blocks".into(), Value::Array(blocks(root)));
    data.insert("headers".into(), Value::Array(Vec::new()));
    data.insert("footers".into(), Value::Array(Vec::new()));
    data.insert("footnotes".into(), Value::Array(Vec::new()));
    data.insert("endnotes".into(), Value::Array(Vec::new()));
    data.insert("comments".into(), Value::Array(Vec::new()));
    let mut relations: Vec<(String, String)> = package
        .relations(part)?
        .values()
        .into_iter()
        .cloned()
        .collect();
    relations.sort();
    for (kind, target) in relations {
        let key = match plural_key(&kind) {
            Some(k) => k,
            None => continue,
        };
        if !package.archive.has(&target) {
            continue;
        }
        let extra = package.xml(&target)?;
        if kind == "header" || kind == "footer" {
            let new_blocks = blocks(&extra);
            if let Some(Value::Array(list)) = data.get_mut(key) {
                list.extend(new_blocks);
            }
        } else {
            for note in &extra.children {
                if attribute(note, "type").is_none() {
                    let new_blocks = blocks(note);
                    if let Some(Value::Array(list)) = data.get_mut(key) {
                        list.extend(new_blocks);
                    }
                }
            }
        }
    }
    Ok((data, Vec::new()))
}

fn date_styles(package: &mut Package, target: Option<String>) -> Result<HashSet<usize>> {
    let target = match target {
        Some(t) if package.archive.has(&t) => t,
        _ => return Ok(HashSet::new()),
    };
    let styles = package.xml(&target)?;
    let mut custom: HashMap<Option<String>, bool> = HashMap::new();
    for fmt in iterate(&styles, "numFmt") {
        let format_code = get_attr(fmt, "formatCode").unwrap_or("");
        let cleaned = FORMAT_CLEAN_RE.replace_all(format_code, "");
        let code = cleaned.to_lowercase();
        if code.contains("[h") || code.contains("[m") || code.contains("[s") {
            continue;
        }
        let without_brackets = BRACKET_RE.replace_all(&code, "");
        let has_date = without_brackets
            .chars()
            .any(|c| matches!(c, 'y' | 'm' | 'd' | 'h' | 's'));
        custom.insert(get_attr(fmt, "numFmtId").map(|v| v.to_string()), has_date);
    }
    let mut found: HashSet<usize> = HashSet::new();
    for group in iterate(&styles, "cellXfs") {
        let mut index = 0usize;
        for xf in &group.children {
            if local(&xf.tag) != "xf" {
                continue;
            }
            let number = get_attr(xf, "numFmtId").unwrap_or("0");
            let custom_key = Some(number.to_string());
            let custom_value = custom.get(&custom_key).copied().unwrap_or(false);
            let builtin = number.bytes().all(|b| b.is_ascii_digit())
                && !number.is_empty()
                && number
                    .parse::<u64>()
                    .map(|v| BUILTIN_DATE_FORMATS.contains(&v))
                    .unwrap_or(false)
                && !custom.contains_key(&custom_key);
            if custom_value || builtin {
                found.insert(index);
            }
            index += 1;
        }
    }
    Ok(found)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

fn py_round_ties_even(x: f64) -> f64 {
    let floor = x.floor();
    let diff = x - floor;
    if diff < 0.5 {
        floor
    } else if diff > 0.5 {
        floor + 1.0
    } else if (floor as i64) % 2 == 0 {
        floor
    } else {
        floor + 1.0
    }
}

fn py_float(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => Some(f64::NAN),
        _ => trimmed.parse::<f64>().ok(),
    }
}

fn format_date_time(base_days: i64, total_seconds: i64, time_only: bool) -> Option<String> {
    let rem = total_seconds.rem_euclid(86400);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    if time_only {
        return Some(format!("{h:02}:{m:02}:{s:02}"));
    }
    let day_offset = total_seconds.div_euclid(86400);
    let day = base_days.checked_add(day_offset)?;
    let (year, month, day_of_month) = civil_from_days(day);
    if !(1..=9999).contains(&year) {
        return None;
    }
    let date = format!("{year:04}-{month:02}-{day_of_month:02}");
    if rem == 0 {
        Some(date)
    } else {
        Some(format!("{date}T{h:02}:{m:02}:{s:02}"))
    }
}

pub fn excel_date(raw: &str, date1904: bool) -> Option<String> {
    let serial = py_float(raw)?;
    if serial.is_nan() || serial.is_infinite() {
        return None;
    }
    let base_days = if date1904 {
        days_from_civil(1904, 1, 1)
    } else {
        days_from_civil(1899, 12, 30)
    };
    if (0.0..1.0).contains(&serial) {
        let seconds = py_round_ties_even(serial * 86400.0);
        if !seconds.is_finite() {
            return None;
        }
        if seconds > i64::MAX as f64 || seconds < i64::MIN as f64 {
            return None;
        }
        return format_date_time(base_days, seconds as i64, true);
    }
    if serial < 0.0 || (!date1904 && serial < 61.0) {
        return None;
    }
    let seconds = py_round_ties_even(serial * 86400.0);
    if !seconds.is_finite() {
        return None;
    }
    if seconds > i64::MAX as f64 || seconds < i64::MIN as f64 {
        return None;
    }
    format_date_time(base_days, seconds as i64, false)
}

fn last_child<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    element
        .children
        .iter()
        .rev()
        .find(|c| local(&c.tag) == name)
}

fn sheet_object(name: Option<&str>, state: &str, cells: Vec<Value>) -> Value {
    let mut sheet = Map::new();
    sheet.insert(
        "name".into(),
        match name {
            Some(v) => Value::String(v.to_string()),
            None => Value::Null,
        },
    );
    sheet.insert("state".into(), Value::String(state.to_string()));
    sheet.insert("cells".into(), Value::Array(cells));
    Value::Object(sheet)
}

fn read_xlsx(
    package: &mut Package,
    part: &str,
    root: &Element,
    args: &Options,
) -> Result<(Map<String, Value>, Vec<String>, bool)> {
    let relations = package.relations(part)?;
    let mut targets: HashMap<String, String> = HashMap::new();
    for (kind, target) in relations.values() {
        targets.insert(kind.clone(), target.clone());
    }
    let mut shared: Vec<String> = Vec::new();
    if let Some(name) = targets.get("sharedStrings").cloned()
        && package.archive.has(&name)
    {
        let shared_root = package.xml(&name)?;
        for item in iterate(&shared_root, "si") {
            shared.push(inline_text(item, false));
        }
    }
    let dates = date_styles(package, targets.get("styles").cloned())?;
    let date1904 = iterate(root, "workbookPr")
        .iter()
        .any(|e| matches!(get_attr(e, "date1904"), Some("1") | Some("true")));
    let mut sheets: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    let mut chars: u64 = 0;
    for sheet in iterate(root, "sheet") {
        let relation = relations.get(relation_id(sheet));
        if relation.is_none() || relation.map(|(k, _)| k.as_str()) != Some("worksheet") {
            warnings.push(format!(
                "sheet {} is not a readable worksheet",
                py_repr_option(get_attr(sheet, "name"))
            ));
            continue;
        }
        let target = relation.map(|(_, t)| t.clone()).unwrap_or_default();
        let sheet_name = get_attr(sheet, "name").map(|v| v.to_string());
        let sheet_state = get_attr(sheet, "state").unwrap_or("visible").to_string();
        let worksheet = package.xml(&target)?;
        let cells_elements = iterate(&worksheet, "c");
        let mut cells: Vec<Value> = Vec::new();
        for cell in cells_elements {
            let v_el = last_child(cell, "v");
            let f_el = last_child(cell, "f");
            let is_el = last_child(cell, "is");
            let raw: Option<String> = v_el.and_then(|e| raw_text(e).map(|t| t.to_string()));
            let formula: Option<String> = f_el.and_then(|e| raw_text(e).map(|t| t.to_string()));
            let formula_truthy = formula.as_deref().map(|f| !f.is_empty()).unwrap_or(false);
            let original_kind = get_attr(cell, "t").unwrap_or("n").to_string();
            let (kind, value): (String, Value) = if original_kind == "inlineStr"
                && let Some(inline) = is_el
            {
                (
                    "string".to_string(),
                    Value::String(inline_text(inline, false)),
                )
            } else if raw.is_none() {
                if !formula_truthy {
                    continue;
                }
                ("empty".to_string(), Value::Null)
            } else {
                let raw_text_value = raw.clone().unwrap_or_default();
                match original_kind.as_str() {
                    "s" => {
                        let index = if !raw_text_value.is_empty()
                            && raw_text_value.bytes().all(|b| b.is_ascii_digit())
                        {
                            raw_text_value.parse::<usize>().ok()
                        } else {
                            None
                        };
                        let index = match index {
                            Some(i) if i < shared.len() => i,
                            _ => {
                                return Err(Failure::new(
                                    "invalid_document",
                                    format!(
                                        "bad shared string index {}",
                                        py_repr_str(&raw_text_value)
                                    ),
                                ));
                            }
                        };
                        ("string".to_string(), Value::String(shared[index].clone()))
                    }
                    "b" => ("boolean".to_string(), Value::Bool(raw_text_value == "1")),
                    "e" => ("error".to_string(), Value::String(raw_text_value)),
                    "n" => {
                        let style = get_attr(cell, "s").unwrap_or("0");
                        let is_date_style = !style.is_empty()
                            && style.bytes().all(|b| b.is_ascii_digit())
                            && style
                                .parse::<usize>()
                                .map(|v| dates.contains(&v))
                                .unwrap_or(false);
                        if is_date_style {
                            if let Some(iso) = excel_date(&raw_text_value, date1904) {
                                ("date".to_string(), Value::String(iso))
                            } else {
                                ("number".to_string(), Value::String(raw_text_value))
                            }
                        } else {
                            ("number".to_string(), Value::String(raw_text_value))
                        }
                    }
                    other => {
                        let kind = if other == "d" { "date" } else { "string" };
                        (kind.to_string(), Value::String(raw_text_value))
                    }
                }
            };
            if total >= args.max_cells || chars >= args.max_chars as u64 {
                warnings.push(format!("stopped after {total} cells"));
                sheets.push(sheet_object(sheet_name.as_deref(), &sheet_state, cells));
                let mut data = Map::new();
                data.insert("sheets".into(), Value::Array(sheets));
                return Ok((data, warnings, true));
            }
            total += 1;
            let mut entry = Map::new();
            entry.insert(
                "ref".into(),
                match get_attr(cell, "r") {
                    Some(v) => Value::String(v.to_string()),
                    None => Value::Null,
                },
            );
            entry.insert("type".into(), Value::String(kind));
            entry.insert("value".into(), value.clone());
            if formula_truthy && let Some(f) = formula {
                entry.insert("formula".into(), Value::String(f));
            }
            chars += match &value {
                Value::String(s) => py_len(s) as u64,
                _ => 8,
            };
            cells.push(Value::Object(entry));
        }
        sheets.push(sheet_object(sheet_name.as_deref(), &sheet_state, cells));
    }
    let mut data = Map::new();
    data.insert("sheets".into(), Value::Array(sheets));
    Ok((data, warnings, false))
}

fn read_pptx(
    package: &mut Package,
    part: &str,
    root: &Element,
) -> Result<(Map<String, Value>, Vec<String>)> {
    let relations = package.relations(part)?;
    let mut slides: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let slide_ids = iterate(root, "sldId");
    for (idx, slide_id) in slide_ids.iter().enumerate() {
        let number = idx + 1;
        let relation = relations.get(relation_id(slide_id));
        let (_, slide_target) = match relation {
            Some(v) => v.clone(),
            None => {
                warnings.push(format!("slide {number} is missing"));
                continue;
            }
        };
        let slide = package.xml(&slide_target)?;
        let mut notes: Vec<Value> = Vec::new();
        let note_relations = package.relations(&slide_target)?;
        for (kind, target) in note_relations.values() {
            if kind == "notesSlide" && package.archive.has(target) {
                let notes_el = package.xml(target)?;
                notes.extend(blocks(&notes_el));
            }
        }
        let mut obj = Map::new();
        obj.insert("number".into(), Value::from(number));
        obj.insert(
            "hidden".into(),
            Value::Bool(matches!(
                get_attr(&slide, "show"),
                Some("0") | Some("false")
            )),
        );
        obj.insert("blocks".into(), Value::Array(blocks(&slide)));
        obj.insert("notes".into(), Value::Array(notes));
        slides.push(Value::Object(obj));
    }
    let mut data = Map::new();
    data.insert("slides".into(), Value::Array(slides));
    Ok((data, warnings))
}

pub fn command_office(file: &str, opts: &Options) -> Result<(String, Value, Vec<String>, bool)> {
    let bytes = read_whole(file, opts)?;
    if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
        return Err(Failure::new(
            "unsupported_format",
            "legacy or password-protected Office file (OLE); not supported",
        ));
    }
    let archive = Archive::new(&bytes, opts)?;
    let mut package = Package::new(archive, opts.max_elements);
    let root_rels = package.relations("")?;
    let main = root_rels
        .values()
        .into_iter()
        .find(|(kind, _)| kind == "officeDocument")
        .map(|(_, target)| target.clone());
    let main = match main {
        Some(m) => m,
        None => {
            return Err(Failure::new(
                "unsupported_format",
                "not an OOXML document (docx, xlsx or pptx)",
            ));
        }
    };
    let document = package.xml(&main)?;
    let root_local = local(&document.tag).to_string();
    let (kind, mut data, warnings, stopped) = match root_local.as_str() {
        "document" => {
            let (data, warnings) = read_docx(&mut package, &main, &document)?;
            ("docx".to_string(), data, warnings, false)
        }
        "workbook" => {
            let (data, warnings, stopped) = read_xlsx(&mut package, &main, &document, opts)?;
            ("xlsx".to_string(), data, warnings, stopped)
        }
        "presentation" => {
            let (data, warnings) = read_pptx(&mut package, &main, &document)?;
            ("pptx".to_string(), data, warnings, false)
        }
        _ => {
            return Err(Failure::new(
                "unsupported_format",
                format!("unsupported main part <{root_local}>"),
            ));
        }
    };
    let props = package.properties()?;
    let mut output = Map::new();
    output.insert("properties".into(), props);
    for (key, value) in std::mem::take(&mut data) {
        output.insert(key, value);
    }
    Ok((kind, Value::Object(output), warnings, stopped))
}
