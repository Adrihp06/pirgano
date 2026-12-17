use crate::support::{
    BOE_ORIGIN, OfflineFixtures, Result, is_boe_url, join_url, mapped_fetch_url, resolve_recipe,
};
use bench_documents::util::collapse;
use clap::Parser;
use regex::Regex;
use scraper::{Html, Selector};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;
use url::Url;

const USER_AGENT: &str = "pirgano";

#[derive(Clone, Debug)]
pub struct FieldRule {
    pub key: String,
    pub selector: String,
    pub attribute: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CaptureRule {
    pub key: String,
    pub pattern: String,
}

#[derive(Clone, Debug)]
pub struct Recipe {
    pub item: String,
    pub filter: Option<String>,
    pub fields: Vec<FieldRule>,
    pub captures: Vec<CaptureRule>,
}

impl Recipe {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .map_err(|error| format!("cannot read recipe {}: {error}", path.display()))?;
        Self::from_text(&text)
    }

    pub fn from_text(text: &str) -> Result<Self> {
        let value: toml::Value =
            toml::from_str(text).map_err(|error| format!("invalid recipe: {error}"))?;
        let table = value
            .as_table()
            .ok_or_else(|| "recipe is not a table".to_string())?;
        let item = table
            .get("item")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| "recipe is missing item".to_string())?
            .to_string();
        let filter = match table.get("filter") {
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or_else(|| "recipe filter is not a string".to_string())?
                    .to_string(),
            ),
            None => None,
        };
        let mut fields = Vec::new();
        if let Some(fields_table) = table.get("fields") {
            let fields_table = fields_table
                .as_table()
                .ok_or_else(|| "recipe fields is not a table".to_string())?;
            for (key, rule) in fields_table {
                let rule = rule
                    .as_str()
                    .ok_or_else(|| format!("field {key:?} is not a string"))?;
                let (selector, attribute) = match rule.split_once('@') {
                    Some((selector, attr)) if !attr.is_empty() => {
                        (selector.to_string(), Some(attr.to_string()))
                    }
                    Some((selector, _)) => (selector.to_string(), None),
                    None => (rule.to_string(), None),
                };
                fields.push(FieldRule {
                    key: key.clone(),
                    selector,
                    attribute,
                });
            }
        }
        let mut captures = Vec::new();
        if let Some(captures_table) = table.get("captures") {
            let captures_table = captures_table
                .as_table()
                .ok_or_else(|| "recipe captures is not a table".to_string())?;
            for (key, pattern) in captures_table {
                let pattern = pattern
                    .as_str()
                    .ok_or_else(|| format!("capture {key:?} is not a string"))?;
                captures.push(CaptureRule {
                    key: key.clone(),
                    pattern: pattern.to_string(),
                });
            }
        }
        Ok(Self {
            item,
            filter,
            fields,
            captures,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct RobotRules {
    rules: Vec<(bool, String)>,
}

impl RobotRules {
    pub fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        let mut agents: Vec<String> = Vec::new();
        let mut group_rules: Vec<(bool, String)> = Vec::new();
        let mut in_rules = false;
        let flush = |rules: &mut Vec<(bool, String)>,
                     agents: &[String],
                     group_rules: &mut Vec<(bool, String)>| {
            let applies = agents
                .iter()
                .any(|agent| agent == "*" || "pirgano".contains(agent.as_str()));
            if applies {
                rules.extend(group_rules.iter().cloned());
            }
            group_rules.clear();
        };
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "user-agent" => {
                    if in_rules {
                        flush(&mut rules, &agents, &mut group_rules);
                        agents.clear();
                        in_rules = false;
                    }
                    if !value.is_empty() {
                        agents.push(value.to_ascii_lowercase());
                    }
                }
                "allow" | "disallow" => {
                    if agents.is_empty() {
                        continue;
                    }
                    in_rules = true;
                    if !value.is_empty() {
                        group_rules.push((key == "allow", value.to_string()));
                    }
                }
                _ => {}
            }
        }
        if !agents.is_empty() {
            flush(&mut rules, &agents, &mut group_rules);
        }
        Self { rules }
    }

    pub fn can_fetch(&self, path: &str) -> bool {
        let mut best: Option<(usize, bool)> = None;
        for (allow, rule_path) in &self.rules {
            if path.starts_with(rule_path)
                && best.is_none_or(|(length, _)| rule_path.len() > length)
            {
                best = Some((rule_path.len(), *allow));
            }
        }
        best.map(|(_, allow)| allow).unwrap_or(true)
    }
}

pub struct Session {
    agent: ureq::Agent,
    base: Option<String>,
    robots: RobotRules,
}

impl Session {
    pub fn new(base: Option<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .redirects(0)
            .user_agent(USER_AGENT)
            .try_proxy_from_env(false)
            .build();
        Self {
            agent,
            base,
            robots: RobotRules::default(),
        }
    }

    pub fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }

    fn fetch_unchecked(&self, logical: &str) -> Result<Vec<u8>> {
        let fetch_url = mapped_fetch_url(logical, self.base.as_deref())?;
        match self.agent.get(&fetch_url).call() {
            Ok(response) => {
                let status = response.status();
                if status != 200 {
                    return Err(format!("HTTP {status}"));
                }
                let mut reader = response.into_reader();
                let mut data = Vec::new();
                reader
                    .read_to_end(&mut data)
                    .map_err(|error| format!("cannot read response for {logical}: {error}"))?;
                Ok(data)
            }
            Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code}")),
            Err(ureq::Error::Transport(error)) => {
                Err(format!("request failed for {logical}: {error}"))
            }
        }
    }

    pub fn fetch_robots(&mut self) -> Result<()> {
        let robots_url = format!("{BOE_ORIGIN}/robots.txt");
        let data = match self.fetch_unchecked(&robots_url) {
            Ok(data) => data,
            Err(error) => return Err(format!("robots unavailable: {error}")),
        };
        let text = String::from_utf8_lossy(&data);
        self.robots = RobotRules::parse(&text);
        Ok(())
    }

    pub fn get(&self, url: &str) -> Result<Vec<u8>> {
        if !is_boe_url(url) || !self.robots.can_fetch(url_path(url)?.as_str()) {
            return Err(format!("Outside BOE or forbidden by robots: {url}"));
        }
        self.fetch_unchecked(url)
    }
}

fn url_path(url: &str) -> Result<String> {
    let parsed = Url::parse(url).map_err(|error| format!("invalid URL {url}: {error}"))?;
    let mut path = parsed.path().to_string();
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    Ok(path)
}

pub fn is_pdf_url(url: &str) -> Result<bool> {
    let parsed = Url::parse(url).map_err(|error| format!("invalid URL {url}: {error}"))?;
    Ok(parsed.path().to_ascii_lowercase().ends_with(".pdf"))
}

fn node_text(node: scraper::ElementRef<'_>) -> String {
    let joined = node
        .text()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    collapse(&joined)
}

pub fn listing_from_html(html: &str, url: &str, recipe: &Recipe) -> Result<Vec<Value>> {
    let document = Html::parse_document(html);
    let item_selector = Selector::parse(&recipe.item)
        .map_err(|error| format!("invalid item selector: {error:?}"))?;
    let filter = match &recipe.filter {
        Some(pattern) => {
            Some(Regex::new(pattern).map_err(|error| format!("invalid filter regex: {error}"))?)
        }
        None => None,
    };
    let field_selectors = recipe
        .fields
        .iter()
        .map(|field| {
            Selector::parse(&field.selector)
                .map(|selector| (field, selector))
                .map_err(|error| format!("invalid field selector {:?}: {error:?}", field.selector))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut rows = Vec::new();
    for item in document.select(&item_selector) {
        let mut row = Map::new();
        row.insert("_source".into(), Value::String(url.to_string()));
        for (field, selector) in &field_selectors {
            let Some(node) = item.select(selector).next() else {
                continue;
            };
            let value = match &field.attribute {
                Some(attribute) => {
                    let raw = node.attr(attribute).ok_or_else(|| {
                        format!("missing attribute {attribute:?} for {}", field.key)
                    })?;
                    join_url(url, raw)?
                }
                None => node_text(node),
            };
            row.insert(field.key.clone(), Value::String(value));
        }
        let title = row
            .get("titulo")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if filter.as_ref().is_none_or(|filter| filter.is_match(title)) {
            rows.push(Value::Object(row));
        }
    }
    Ok(rows)
}

pub fn extract_pdf_text(bytes: &[u8]) -> Result<String> {
    let head = &bytes[..bytes.len().min(1024)];
    if !head.windows(5).any(|window| window == b"%PDF-") {
        return Err("No readable PDF text".into());
    }
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }));
    let raw = match parsed {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Err("No readable PDF text".into());
    }
    Ok(collapsed)
}

fn compiled_captures(recipe: &Recipe) -> Result<Vec<(String, Regex)>> {
    recipe
        .captures
        .iter()
        .map(|capture| {
            Regex::new(&capture.pattern)
                .map(|regex| (capture.key.clone(), regex))
                .map_err(|error| format!("invalid capture {:?}: {error}", capture.key))
        })
        .collect()
}

fn apply_captures(row: &mut Map<String, Value>, text: &str, captures: &[(String, Regex)]) {
    for (key, regex) in captures {
        let Some(found) = regex.captures(text) else {
            continue;
        };
        let value = if regex.captures_len() > 1 {
            found.get(1).map(|matched| matched.as_str().to_string())
        } else {
            found.get(0).map(|matched| matched.as_str().to_string())
        };
        if let Some(value) = value {
            row.insert(key.clone(), Value::String(value));
        }
    }
}

pub fn documents(mut rows: Vec<Value>, session: &Session, recipe: &Recipe) -> Result<Value> {
    let captures = compiled_captures(recipe)?;
    for row in &mut rows {
        let object = row
            .as_object_mut()
            .ok_or_else(|| "row is not an object".to_string())?;
        let pdf_url = object
            .get("pdf")
            .and_then(Value::as_str)
            .ok_or_else(|| "row is missing pdf field".to_string())?
            .to_string();
        let bytes = session.get(&pdf_url)?;
        let text = extract_pdf_text(&bytes)?;
        object.insert(
            "_pdf_chars".into(),
            Value::String(text.chars().count().to_string()),
        );
        apply_captures(object, &text, &captures);
    }
    Ok(json!({ "rows": rows }))
}

pub fn direct_pdf(url: &str, session: &Session, recipe: &Recipe) -> Result<Value> {
    let bytes = session.get(url)?;
    let text = extract_pdf_text(&bytes)?;
    let captures = compiled_captures(recipe)?;
    let mut row = Map::new();
    row.insert("_source".into(), Value::String(url.to_string()));
    row.insert("pdf".into(), Value::String(url.to_string()));
    row.insert(
        "_pdf_chars".into(),
        Value::String(text.chars().count().to_string()),
    );
    apply_captures(&mut row, &text, &captures);
    Ok(json!({ "rows": [Value::Object(row)] }))
}

#[derive(Clone, Debug, Parser)]
#[command(name = "bot", about = "Native Rust port of examples/canarias/bot.py")]
pub struct BotArgs {
    pub url: String,
    #[arg(long)]
    pub plain: bool,
    #[arg(long)]
    pub recipe: Option<PathBuf>,
    #[arg(long)]
    pub fixtures: Option<PathBuf>,
    #[arg(long)]
    pub base_url: Option<String>,
}

pub fn run_bot(args: &BotArgs) -> Result<Value> {
    let recipe_path = resolve_recipe(args.recipe.as_deref())?;
    let recipe = Recipe::load(&recipe_path)?;
    if args.fixtures.is_some() && args.base_url.is_some() {
        return Err("use only one of --fixtures and --base-url".into());
    }
    let _offline = match &args.fixtures {
        Some(path) => Some(OfflineFixtures::open(Some(path.as_path()))?),
        None => None,
    };
    let base = match (&args.fixtures, &args.base_url) {
        (Some(_), None) => Some(
            _offline
                .as_ref()
                .map(|offline| offline.base.clone())
                .ok_or_else(|| "fixtures were not started".to_string())?,
        ),
        (None, Some(base)) => Some(base.clone()),
        _ => None,
    };
    let mut session = Session::new(base);
    session.fetch_robots()?;
    if is_pdf_url(&args.url)? {
        direct_pdf(&args.url, &session, &recipe)
    } else {
        let html_bytes = session.get(&args.url)?;
        let html = String::from_utf8_lossy(&html_bytes);
        let rows = listing_from_html(&html, &args.url, &recipe)?;
        documents(rows, &session, &recipe)
    }
}

pub fn run_bot_stdout(args: &BotArgs) -> Result<()> {
    let result = run_bot(args)?;
    println!(
        "{}",
        serde_json::to_string(&result)
            .map_err(|error| format!("json serialization failed: {error}"))?
    );
    Ok(())
}
