use crate::error::{Failure, Result};
use crate::util::py_repr_str;

pub const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Options {
    pub max_input_bytes: u64,
    pub max_member_bytes: u64,
    pub max_total_bytes: u64,
    pub max_entries: u64,
    pub max_ratio: u64,
    pub max_elements: i64,
    pub max_chars: usize,
    pub max_memory_mib: u64,
    pub timeout: u64,
    pub root: Option<String>,
    pub max_cells: u64,
    pub max_items: usize,
    pub lang: String,
    pub first_page: u64,
    pub max_pages: u64,
    pub dpi: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_input_bytes: 50 * MIB,
            max_member_bytes: 32 * MIB,
            max_total_bytes: 128 * MIB,
            max_entries: 10_000,
            max_ratio: 200,
            max_elements: 1_000_000,
            max_chars: 200_000,
            max_memory_mib: 1024,
            timeout: 60,
            root: None,
            max_cells: 50_000,
            max_items: 500,
            lang: "auto".to_string(),
            first_page: 1,
            max_pages: 10,
            dpi: 200,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Command {
    Office { file: String },
    ZipList { file: String },
    ZipRead { file: String, member: String },
    Feed { file: String },
    Ocr { file: String },
    Doctor,
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Office { .. } => "office",
            Command::ZipList { .. } | Command::ZipRead { .. } => "zip",
            Command::Feed { .. } => "feed",
            Command::Ocr { .. } => "ocr",
            Command::Doctor => "doctor",
        }
    }

    pub fn is_zip_read(&self) -> bool {
        matches!(self, Command::ZipRead { .. })
    }
}

#[derive(Debug)]
pub enum ParseAction {
    Run(Command, Options),
    Help(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandKind {
    Office,
    ZipList,
    ZipRead,
    Feed,
    Ocr,
    Doctor,
}

fn common_flags() -> Vec<&'static str> {
    vec![
        "--max-input-bytes",
        "--max-member-bytes",
        "--max-total-bytes",
        "--max-entries",
        "--max-ratio",
        "--max-elements",
        "--max-chars",
        "--max-memory-mib",
        "--timeout",
        "--root",
    ]
}

fn specific_flags(kind: CommandKind) -> Vec<&'static str> {
    match kind {
        CommandKind::Office => vec!["--max-cells"],
        CommandKind::ZipList | CommandKind::ZipRead => vec![],
        CommandKind::Feed => vec!["--max-items"],
        CommandKind::Ocr => vec!["--first-page", "--max-pages", "--dpi", "--lang"],
        CommandKind::Doctor => vec![],
    }
}

fn allowed_flags(kind: CommandKind) -> Vec<&'static str> {
    let mut out = common_flags();
    out.extend(specific_flags(kind));
    out
}

fn normalize_int_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut i = 0usize;
    if chars[0] == '+' || chars[0] == '-' {
        out.push(chars[0]);
        i = 1;
    }
    if i >= chars.len() {
        return None;
    }
    let mut prev_digit = false;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            out.push(c);
            prev_digit = true;
        } else if c == '_' {
            let next_ok = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
            if !prev_digit || !next_ok {
                return None;
            }
            prev_digit = false;
        } else {
            return None;
        }
        i += 1;
    }
    if !prev_digit {
        return None;
    }
    Some(out)
}

fn parse_bounded(flag: &str, text: &str, low: i64, high: i64) -> Result<u64> {
    let value = match normalize_int_text(text).and_then(|v| v.parse::<i64>().ok()) {
        Some(v) => v,
        None => {
            return Err(Failure::usage(format!(
                "argument {flag}: invalid convert value: {}",
                py_repr_str(text)
            )));
        }
    };
    if value < low || value > high {
        return Err(Failure::usage(format!(
            "argument {flag}: must be between {low} and {high}"
        )));
    }
    Ok(value as u64)
}

fn resolve_flag(kind: CommandKind, input: &str) -> Result<Option<&'static str>> {
    let flags = allowed_flags(kind);
    if let Some(&exact) = flags.iter().find(|&&f| f == input) {
        return Ok(Some(exact));
    }
    let matches: Vec<&'static str> = flags
        .iter()
        .copied()
        .filter(|f| f.starts_with(input))
        .collect();
    if matches.len() == 1 {
        Ok(Some(matches[0]))
    } else if matches.len() > 1 {
        Err(Failure::usage(format!(
            "ambiguous option: {input} could match {}",
            matches.join(", ")
        )))
    } else {
        Ok(None)
    }
}

fn looks_like_negative_number(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('-') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    if rest.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if let Some((before, after)) = rest.split_once('.') {
        return before.chars().all(|c| c.is_ascii_digit())
            && !after.is_empty()
            && after.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn take_value(
    tokens: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<String>,
) -> Result<String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    *index += 1;
    if *index >= tokens.len() {
        return Err(Failure::usage(format!(
            "argument {flag}: expected one argument"
        )));
    }
    let value = &tokens[*index];
    if value != "-" && value.starts_with('-') && !looks_like_negative_number(value) {
        return Err(Failure::usage(format!(
            "argument {flag}: expected one argument"
        )));
    }
    Ok(value.clone())
}

fn parse_one(kind: CommandKind, tokens: &[String]) -> Result<ParseAction> {
    let mut opts = Options::default();
    let mut positionals: Vec<String> = Vec::new();
    let needed: Vec<&str> = match kind {
        CommandKind::Office | CommandKind::ZipList | CommandKind::Feed | CommandKind::Ocr => {
            vec!["file"]
        }
        CommandKind::ZipRead => vec!["file", "member"],
        CommandKind::Doctor => vec![],
    };
    let mut extras = Vec::new();
    let mut end_options = false;
    let mut i = 0usize;
    while i < tokens.len() {
        let token = &tokens[i];
        if !end_options {
            if token == "--" {
                end_options = true;
                i += 1;
                continue;
            }
            if token == "-h" || token == "--help" {
                return Ok(ParseAction::Help(help_for_kind(kind)));
            }
            if token != "-" && token.starts_with('-') {
                if token.starts_with("--") {
                    let (name, inline) = match token.split_once('=') {
                        Some((n, v)) => (n, Some(v.to_string())),
                        None => (token.as_str(), None),
                    };
                    let flag = match resolve_flag(kind, name)? {
                        Some(flag) => flag,
                        None => {
                            extras.push(token.as_str());
                            i += 1;
                            continue;
                        }
                    };
                    match flag {
                        "--max-input-bytes" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_input_bytes =
                                parse_bounded(flag, &value, 1, 1024 * MIB as i64)?;
                        }
                        "--max-member-bytes" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_member_bytes =
                                parse_bounded(flag, &value, 1, 256 * MIB as i64)?;
                        }
                        "--max-total-bytes" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_total_bytes =
                                parse_bounded(flag, &value, 1, 1024 * MIB as i64)?;
                        }
                        "--max-entries" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_entries = parse_bounded(flag, &value, 1, 100_000)?;
                        }
                        "--max-ratio" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_ratio = parse_bounded(flag, &value, 1, 10_000)?;
                        }
                        "--max-elements" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_elements = parse_bounded(flag, &value, 1, 10_000_000)? as i64;
                        }
                        "--max-chars" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_chars = parse_bounded(flag, &value, 1, 5_000_000)? as usize;
                        }
                        "--max-memory-mib" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_memory_mib = parse_bounded(flag, &value, 1, 16_384)?;
                        }
                        "--timeout" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.timeout = parse_bounded(flag, &value, 1, 3600)?;
                        }
                        "--root" => {
                            opts.root = Some(take_value(tokens, &mut i, flag, inline)?);
                        }
                        "--max-cells" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_cells = parse_bounded(flag, &value, 1, 2_000_000)?;
                        }
                        "--max-items" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_items = parse_bounded(flag, &value, 1, 100_000)? as usize;
                        }
                        "--first-page" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.first_page = parse_bounded(flag, &value, 1, 1_000_000)?;
                        }
                        "--max-pages" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.max_pages = parse_bounded(flag, &value, 1, 500)?;
                        }
                        "--dpi" => {
                            let value = take_value(tokens, &mut i, flag, inline)?;
                            opts.dpi = parse_bounded(flag, &value, 72, 600)?;
                        }
                        "--lang" => {
                            opts.lang = take_value(tokens, &mut i, flag, inline)?;
                        }
                        _ => {
                            return Err(Failure::usage(format!("unrecognized arguments: {token}")));
                        }
                    }
                    i += 1;
                    continue;
                }
                extras.push(token.as_str());
                i += 1;
                continue;
            }
        }
        if positionals.len() < needed.len() {
            positionals.push(token.clone());
        } else {
            extras.push(token.as_str());
        }
        i += 1;
    }

    if positionals.len() < needed.len() {
        let missing: Vec<&str> = needed[positionals.len()..].to_vec();
        return Err(Failure::usage(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )));
    }
    if !extras.is_empty() {
        let extra = extras.join(" ");
        return Err(Failure::usage(format!("unrecognized arguments: {extra}")));
    }
    let cmd = match kind {
        CommandKind::Office => Command::Office {
            file: positionals[0].clone(),
        },
        CommandKind::ZipList => Command::ZipList {
            file: positionals[0].clone(),
        },
        CommandKind::ZipRead => Command::ZipRead {
            file: positionals[0].clone(),
            member: positionals[1].clone(),
        },
        CommandKind::Feed => Command::Feed {
            file: positionals[0].clone(),
        },
        CommandKind::Ocr => Command::Ocr {
            file: positionals[0].clone(),
        },
        CommandKind::Doctor => Command::Doctor,
    };
    Ok(ParseAction::Run(cmd, opts))
}

pub fn parse_args(args: &[String]) -> Result<ParseAction> {
    if args.is_empty() {
        return Err(Failure::usage(
            "the following arguments are required: command",
        ));
    }
    let first = &args[0];
    if first == "-h" || first == "--help" {
        return Ok(ParseAction::Help(root_help()));
    }
    match first.as_str() {
        "office" => parse_one(CommandKind::Office, &args[1..]),
        "feed" => parse_one(CommandKind::Feed, &args[1..]),
        "ocr" => parse_one(CommandKind::Ocr, &args[1..]),
        "doctor" => parse_one(CommandKind::Doctor, &args[1..]),
        "zip" => {
            if args.len() < 2 {
                return Err(Failure::usage(
                    "the following arguments are required: action",
                ));
            }
            let action = &args[1];
            if action == "-h" || action == "--help" {
                return Ok(ParseAction::Help(zip_help()));
            }
            match action.as_str() {
                "list" => parse_one(CommandKind::ZipList, &args[2..]),
                "read" => parse_one(CommandKind::ZipRead, &args[2..]),
                other if other.starts_with('-') => {
                    Err(Failure::usage(format!("unrecognized arguments: {other}")))
                }
                other => Err(Failure::usage(format!(
                    "argument action: invalid choice: {} (choose from list, read)",
                    py_repr_str(other)
                ))),
            }
        }
        other if other.starts_with('-') => {
            Err(Failure::usage(format!("unrecognized arguments: {other}")))
        }
        other => Err(Failure::usage(format!(
            "argument command: invalid choice: {} (choose from office, zip, feed, ocr, doctor)",
            py_repr_str(other)
        ))),
    }
}

fn root_help() -> String {
    String::from(
        r#"usage: pirgano-documents [-h] {office,zip,feed,ocr,doctor} ...

Read local Office files, ZIP archives, feeds, sitemaps and scans as JSON.

positional arguments:
  {office,zip,feed,ocr,doctor}
    office              docx, xlsx or pptx to JSON
    zip                 list or read a ZIP without extracting
    feed                RSS, Atom or sitemap file
    ocr                 text from a PDF or image
    doctor              report optional OCR tools

options:
  -h, --help            show this help message and exit
"#,
    )
}

fn zip_help() -> String {
    String::from(
        r#"usage: pirgano-documents zip [-h] {list,read} ...

positional arguments:
  {list,read}

options:
  -h, --help   show this help message and exit
"#,
    )
}

fn help_for_kind(kind: CommandKind) -> String {
    match kind {
        CommandKind::Office => String::from(
            r#"usage: pirgano-documents office [-h] [--max-input-bytes N]
                                [--max-member-bytes N] [--max-total-bytes N]
                                [--max-entries N] [--max-ratio N]
                                [--max-elements N] [--max-chars N]
                                [--max-memory-mib N] [--timeout N]
                                [--root DIR] [--max-cells MAX_CELLS]
                                file

positional arguments:
  file

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
  --max-cells MAX_CELLS
"#,
        ),
        CommandKind::ZipList => String::from(
            r#"usage: pirgano-documents zip list [-h] [--max-input-bytes N]
                                  [--max-member-bytes N] [--max-total-bytes N]
                                  [--max-entries N] [--max-ratio N]
                                  [--max-elements N] [--max-chars N]
                                  [--max-memory-mib N] [--timeout N]
                                  [--root DIR]
                                  file

positional arguments:
  file

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
"#,
        ),
        CommandKind::ZipRead => String::from(
            r#"usage: pirgano-documents zip read [-h] [--max-input-bytes N]
                                  [--max-member-bytes N] [--max-total-bytes N]
                                  [--max-entries N] [--max-ratio N]
                                  [--max-elements N] [--max-chars N]
                                  [--max-memory-mib N] [--timeout N]
                                  [--root DIR]
                                  file member

positional arguments:
  file
  member

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
"#,
        ),
        CommandKind::Feed => String::from(
            r#"usage: pirgano-documents feed [-h] [--max-input-bytes N]
                              [--max-member-bytes N] [--max-total-bytes N]
                              [--max-entries N] [--max-ratio N]
                              [--max-elements N] [--max-chars N]
                              [--max-memory-mib N] [--timeout N] [--root DIR]
                              [--max-items MAX_ITEMS]
                              file

positional arguments:
  file

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
  --max-items MAX_ITEMS
"#,
        ),
        CommandKind::Ocr => String::from(
            r#"usage: pirgano-documents ocr [-h] [--max-input-bytes N] [--max-member-bytes N]
                             [--max-total-bytes N] [--max-entries N]
                             [--max-ratio N] [--max-elements N]
                             [--max-chars N] [--max-memory-mib N]
                             [--timeout N] [--root DIR] [--lang LANG]
                             [--first-page FIRST_PAGE] [--max-pages MAX_PAGES]
                             [--dpi DPI]
                             file

positional arguments:
  file

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
  --lang LANG           language hint for metadata only. Recognition is
                        multilingual
  --first-page FIRST_PAGE
  --max-pages MAX_PAGES
  --dpi DPI
"#,
        ),
        CommandKind::Doctor => String::from(
            r#"usage: pirgano-documents doctor [-h] [--max-input-bytes N]
                                [--max-member-bytes N] [--max-total-bytes N]
                                [--max-entries N] [--max-ratio N]
                                [--max-elements N] [--max-chars N]
                                [--max-memory-mib N] [--timeout N]
                                [--root DIR]

options:
  -h, --help            show this help message and exit
  --max-input-bytes N   default 52428800
  --max-member-bytes N  default 33554432
  --max-total-bytes N   default 134217728
  --max-entries N       default 10000
  --max-ratio N         default 200
  --max-elements N      default 1000000
  --max-chars N         default 200000
  --max-memory-mib N    default 1024
  --timeout N           default 60
  --root DIR            only read files beneath DIR
"#,
        ),
    }
}
