use crate::util::{
    Result, canonical_json, collapse, json_bytes_pretty, normalize_absolute, sha256_bytes,
    sha256_file,
};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const SCHEMA: u64 = 1;
pub const FIELDS: [&str; 3] = ["expediente", "valor_estimado_eur", "plazo"];
pub const TEXT_LIMIT: usize = 20_000;
pub const SOURCE_NOTE: &str = "Public BOE notices published in September and October 2026. The two listing pages are complete daily indexes; the notice HTML pages are the official text used for expected values and coverage reference.";

pub const DOCUMENT_SOURCES: [(&str, &str, Option<&str>); 5] = [
    ("31534", "2026-09-29", Some("list-2026-09-29")),
    ("31537", "2026-09-29", Some("list-2026-09-29")),
    ("33965", "2026-10-19", None),
    ("34244", "2026-10-21", Some("list-2026-10-21")),
    ("35459", "2026-10-30", None),
];

pub const LISTING_SOURCES: [(&str, &str, &str, &str, &[&str]); 2] = [
    (
        "list-2026-09-29",
        "boe29",
        "boe29.html",
        "/boe/dias/2026/09/29/",
        &["31534", "31537"],
    ),
    (
        "list-2026-10-21",
        "boe21",
        "boe21.html",
        "/boe/dias/2026/10/21/",
        &["34244"],
    ),
];

pub fn default_project_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub fn default_fixtures_dir(project_root: &Path) -> PathBuf {
    project_root
        .join("scripts")
        .join("bench_documents_fixtures")
}

pub fn default_recipe_path(project_root: &Path) -> PathBuf {
    project_root
        .join("examples")
        .join("canarias")
        .join("boe.toml")
}

pub fn resolve_recipe_path(project_root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    explicit
        .map(Path::to_path_buf)
        .or_else(|| Some(default_recipe_path(project_root)))
}

#[derive(Clone, Debug)]
pub struct ReferenceDocument {
    pub id: String,
    pub date: String,
    pub pdf: String,
    pub title: String,
    pub fields: Map<String, Value>,
    pub body_text: String,
}

#[derive(Clone, Debug)]
pub struct ReferenceListing {
    pub name: String,
    pub file: String,
    pub url: String,
    pub documents: Vec<String>,
    pub rows_total: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Reference {
    pub schema: u64,
    pub source: String,
    pub recipe: String,
    pub recipe_sha256: String,
    pub documents: Vec<ReferenceDocument>,
    pub listings: Vec<ReferenceListing>,
}

impl Reference {
    fn to_json(&self) -> Value {
        let mut root = Map::new();
        root.insert("schema".into(), Value::from(self.schema));
        root.insert("source".into(), Value::String(self.source.clone()));
        root.insert("recipe".into(), Value::String(self.recipe.clone()));
        root.insert(
            "recipe_sha256".into(),
            Value::String(self.recipe_sha256.clone()),
        );
        let documents: Vec<Value> = self
            .documents
            .iter()
            .map(|doc| {
                let mut map = Map::new();
                map.insert("id".into(), Value::String(doc.id.clone()));
                map.insert("date".into(), Value::String(doc.date.clone()));
                map.insert("pdf".into(), Value::String(doc.pdf.clone()));
                map.insert("title".into(), Value::String(doc.title.clone()));
                map.insert("fields".into(), Value::Object(doc.fields.clone()));
                map.insert("body_text".into(), Value::String(doc.body_text.clone()));
                Value::Object(map)
            })
            .collect();
        root.insert("documents".into(), Value::Array(documents));
        let listings: Vec<Value> = self
            .listings
            .iter()
            .map(|listing| {
                let mut map = Map::new();
                map.insert("name".into(), Value::String(listing.name.clone()));
                map.insert("file".into(), Value::String(listing.file.clone()));
                map.insert("url".into(), Value::String(listing.url.clone()));
                map.insert(
                    "documents".into(),
                    Value::Array(
                        listing
                            .documents
                            .iter()
                            .map(|id| Value::String(id.clone()))
                            .collect(),
                    ),
                );
                if let Some(rows_total) = listing.rows_total {
                    map.insert("rows_total".into(), Value::from(rows_total));
                }
                Value::Object(map)
            })
            .collect();
        root.insert("listings".into(), Value::Array(listings));
        Value::Object(root)
    }
}

#[derive(Clone, Debug)]
pub struct Doc {
    pub id: String,
    pub date: String,
    pub pdf: String,
    pub title: String,
    pub body_text: String,
    pub fields: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Listing {
    pub name: String,
    pub file: String,
    pub url: String,
    pub documents: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Scenario {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub documents: Vec<String>,
    pub expect_title: bool,
}

impl Scenario {
    pub fn url(&self, base: &str) -> String {
        format!("{base}{}", self.path)
    }
}

#[derive(Clone, Debug)]
pub struct Fixtures {
    pub root: PathBuf,
    pub docs: Vec<Doc>,
    pub listings: Vec<Listing>,
    pub scenarios: Vec<Scenario>,
    pub reference: Reference,
    pub manifest_files: Map<String, Value>,
    pub recipe_sha256: String,
    pub recipe_path: PathBuf,
    pub recipe_text: String,
    pub recipe: toml::Value,
}

impl Fixtures {
    pub fn doc(&self, id: &str) -> Option<&Doc> {
        self.docs.iter().find(|doc| doc.id == id)
    }

    pub fn scenario(&self, name: &str) -> Option<&Scenario> {
        self.scenarios.iter().find(|scenario| scenario.name == name)
    }

    pub fn pdf_path(doc: &Doc) -> String {
        format!("/boe/dias/{}/pdfs/{}", doc.date.replace('-', "/"), doc.pdf)
    }

    pub fn recipe_json(&self, with_text_chars: bool) -> Result<Value> {
        let mut value = toml_to_json(&self.recipe)?;
        if with_text_chars {
            let object = value
                .as_object_mut()
                .ok_or_else(|| "recipe is not an object".to_string())?;
            object.insert("text_chars".into(), Value::from(TEXT_LIMIT as u64));
        }
        Ok(value)
    }
}

fn toml_to_json(value: &toml::Value) -> Result<Value> {
    Ok(match value {
        toml::Value::String(text) => Value::String(text.clone()),
        toml::Value::Integer(number) => Value::from(*number),
        toml::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        toml::Value::Boolean(flag) => Value::Bool(*flag),
        toml::Value::Datetime(datetime) => Value::String(datetime.to_string()),
        toml::Value::Array(items) => {
            Value::Array(items.iter().map(toml_to_json).collect::<Result<Vec<_>>>()?)
        }
        toml::Value::Table(table) => {
            let mut map = Map::new();
            for (key, item) in table {
                map.insert(key.clone(), toml_to_json(item)?);
            }
            Value::Object(map)
        }
    })
}

pub fn load_fixtures(
    root: &Path,
    project_root: &Path,
    recipe_override: Option<&Path>,
    verify: bool,
) -> Result<Fixtures> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("fixture directory not found: {}: {error}", root.display()))?;
    let manifest_path = root.join("manifest.json");
    let reference_path = root.join("reference.json");
    if !manifest_path.is_file() || !reference_path.is_file() {
        return Err(format!(
            "missing manifest.json or reference.json in {}",
            root.display()
        ));
    }
    let manifest_value: Value = serde_json::from_slice(
        &fs::read(&manifest_path).map_err(|error| format!("cannot read manifest.json: {error}"))?,
    )
    .map_err(|error| format!("invalid manifest.json: {error}"))?;
    if manifest_value.get("schema").and_then(Value::as_u64) != Some(SCHEMA) {
        return Err(format!(
            "unsupported manifest schema: {}",
            manifest_value.get("schema").unwrap_or(&Value::Null)
        ));
    }
    let manifest_files = manifest_value
        .get("files")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if verify {
        for (name, meta) in &manifest_files {
            let path = root.join(name);
            if !path.is_file() {
                return Err(format!("missing fixture file: {}", path.display()));
            }
            let data = fs::read(&path)
                .map_err(|error| format!("cannot read fixture file {name}: {error}"))?;
            if data.len() as u64
                != meta
                    .get("bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX)
            {
                return Err(format!("size mismatch for {name}"));
            }
            if sha256_bytes(&data) != meta.get("sha256").and_then(Value::as_str).unwrap_or("") {
                return Err(format!("sha256 mismatch for {name}"));
            }
        }
    }
    let reference_bytes = fs::read(&reference_path)
        .map_err(|error| format!("cannot read reference.json: {error}"))?;
    if verify
        && let Some(meta) = manifest_files.get("reference.json")
        && sha256_bytes(&reference_bytes)
            != meta.get("sha256").and_then(Value::as_str).unwrap_or("")
    {
        return Err("sha256 mismatch for reference.json".into());
    }
    let reference_value: Value = serde_json::from_slice(&reference_bytes)
        .map_err(|error| format!("invalid reference.json: {error}"))?;
    if reference_value.get("schema").and_then(Value::as_u64) != Some(SCHEMA) {
        return Err(format!(
            "unsupported reference schema: {}",
            reference_value.get("schema").unwrap_or(&Value::Null)
        ));
    }
    let reference_source = reference_value
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reference_recipe = reference_value
        .get("recipe")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reference_recipe_sha = reference_value
        .get("recipe_sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let empty = Vec::new();
    let reference_docs = reference_value
        .get("documents")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let mut reference_documents = Vec::new();
    let mut docs = Vec::new();
    for item in reference_docs {
        let Some(object) = item.as_object() else {
            return Err("reference document is not an object".into());
        };
        let required = ["id", "date", "pdf", "title", "fields", "body_text"];
        let missing_keys: Vec<&str> = required
            .iter()
            .copied()
            .filter(|key| !object.contains_key(*key))
            .collect();
        if !missing_keys.is_empty() {
            return Err(format!("reference document lacks keys: {missing_keys:?}"));
        }
        let get_string = |key: &str| -> Result<String> {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| format!("reference document lacks keys: [{key}]"))
        };
        let id = get_string("id")?;
        let date = get_string("date")?;
        let pdf = get_string("pdf")?;
        let title = get_string("title")?;
        let body_text = get_string("body_text")?;
        let fields_value = object
            .get("fields")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for field in FIELDS {
            if !fields_value.get(field).is_some_and(Value::is_string) {
                return Err(format!("reference document {id} lacks fields"));
            }
        }
        let mut fields = BTreeMap::new();
        for field in FIELDS {
            let value = fields_value
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            fields.insert(field.to_string(), value);
        }
        reference_documents.push(ReferenceDocument {
            id: id.clone(),
            date: date.clone(),
            pdf: pdf.clone(),
            title: title.clone(),
            fields: fields_value,
            body_text: body_text.clone(),
        });
        docs.push(Doc {
            id,
            date,
            pdf,
            title,
            body_text,
            fields,
        });
    }
    if docs.len() != DOCUMENT_SOURCES.len() {
        return Err("reference document count does not match fixture set".into());
    }
    let reference_listings = reference_value
        .get("listings")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let mut reference_listing_models = Vec::new();
    let mut listings = Vec::new();
    for item in reference_listings {
        let Some(object) = item.as_object() else {
            return Err("reference listing is not an object".into());
        };
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let name = text("name");
        let file = text("file");
        let url = text("url");
        let documents: Vec<String> = object
            .get("documents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect();
        let known: Vec<String> = documents
            .iter()
            .filter(|id| docs.iter().any(|doc| &doc.id == *id))
            .cloned()
            .collect();
        if known.len() != documents.len() {
            return Err(format!("listing {name} refers to unknown documents"));
        }
        reference_listing_models.push(ReferenceListing {
            name: name.clone(),
            file: file.clone(),
            url: url.clone(),
            documents: known.clone(),
            rows_total: object.get("rows_total").and_then(Value::as_u64),
        });
        listings.push(Listing {
            name,
            file,
            url,
            documents: known,
        });
    }
    let reference = Reference {
        schema: SCHEMA,
        source: reference_source,
        recipe: reference_recipe,
        recipe_sha256: reference_recipe_sha,
        documents: reference_documents,
        listings: reference_listing_models,
    };
    if listings.is_empty() {
        return Err("reference contains no listings".into());
    }
    let mut scenarios = Vec::new();
    for listing in &listings {
        scenarios.push(Scenario {
            name: listing.name.clone(),
            kind: "listing".into(),
            path: listing.url.clone(),
            documents: listing.documents.clone(),
            expect_title: true,
        });
    }
    for doc in &docs {
        scenarios.push(Scenario {
            name: format!("pdf-{}", doc.id),
            kind: "pdf".into(),
            path: Fixtures::pdf_path(doc),
            documents: vec![doc.id.clone()],
            expect_title: false,
        });
    }
    let recipe_path = recipe_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_recipe_path(project_root));
    let recipe_text = fs::read_to_string(&recipe_path)
        .map_err(|error| format!("cannot read recipe {}: {error}", recipe_path.display()))?;
    let recipe: toml::Value = toml::from_str(&recipe_text)
        .map_err(|error| format!("invalid recipe {}: {error}", recipe_path.display()))?;
    let recipe_sha256 = sha256_file(&recipe_path)?;
    if !reference.recipe_sha256.is_empty() && reference.recipe_sha256 != recipe_sha256 {
        return Err("reference recipe sha256 does not match examples/canarias/boe.toml".into());
    }
    Ok(Fixtures {
        root,
        docs,
        listings,
        scenarios,
        reference,
        manifest_files,
        recipe_sha256,
        recipe_path,
        recipe_text,
        recipe,
    })
}

pub fn recipe_captures(recipe: &toml::Value) -> Result<Map<String, Value>> {
    let captures = recipe
        .get("captures")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| "no captures in recipe".to_string())?;
    if captures.is_empty() {
        return Err("no captures in recipe".into());
    }
    let mut map = Map::new();
    for (key, value) in captures {
        let pattern = value
            .as_str()
            .ok_or_else(|| format!("capture {key:?} is not a string"))?;
        map.insert(key.clone(), Value::String(pattern.to_string()));
    }
    Ok(map)
}

pub fn extract_fields(recipe_text: &str, text: &str) -> Result<Map<String, Value>> {
    let recipe: toml::Value =
        toml::from_str(recipe_text).map_err(|error| format!("invalid recipe: {error}"))?;
    let captures = recipe_captures(&recipe)?;
    let mut values = Map::new();
    for (key, value) in &captures {
        let pattern = value.as_str().unwrap_or("");
        let re =
            Regex::new(pattern).map_err(|error| format!("invalid capture {key:?}: {error}"))?;
        let Some(found) = re.captures(text) else {
            return Err(format!("capture {key:?} does not match reference text"));
        };
        let value = if re.captures_len() > 1 {
            found
                .get(1)
                .map(|m| m.as_str().to_string())
                .ok_or_else(|| format!("capture {key:?} has no group"))?
        } else {
            found
                .get(0)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default()
        };
        values.insert(key.clone(), Value::String(value));
    }
    let missing: Vec<&str> = FIELDS
        .iter()
        .copied()
        .filter(|field| !values.contains_key(*field))
        .collect();
    if !missing.is_empty() {
        return Err(format!("reference misses fields: {missing:?}"));
    }
    Ok(values)
}

pub fn verify_reference(fixtures: &Fixtures) -> Result<()> {
    for doc in &fixtures.docs {
        if doc.body_text.chars().count() < 1000 {
            return Err(format!("reference document {} body is too short", doc.id));
        }
        let extracted = extract_fields(
            &fixtures.recipe_text,
            &format!("{} {}", doc.title, doc.body_text),
        )?;
        for field in FIELDS {
            let expected = doc.fields.get(field).map(String::as_str);
            let actual = extracted.get(field).and_then(Value::as_str);
            if expected != actual {
                return Err(format!(
                    "reference document {} field {field} differs from recipe capture",
                    doc.id
                ));
            }
        }
    }
    for listing in &fixtures.listings {
        let path = fixtures.root.join(&listing.file);
        let page = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read listing {}: {error}", path.display()))?;
        for doc_id in &listing.documents {
            let doc = fixtures.doc(doc_id).ok_or_else(|| {
                format!("listing {} refers to unknown doc {doc_id}", listing.name)
            })?;
            let listed = listing_title(&page, &doc.pdf)?;
            if listed != doc.title {
                return Err(format!(
                    "listing title differs from notice title for {doc_id}"
                ));
            }
        }
    }
    Ok(())
}

pub fn import_report(
    report_dir: &Path,
    fixtures_dir: &Path,
    project_root: &Path,
    recipe_override: Option<&Path>,
) -> Result<(usize, usize)> {
    let report_dir = fs::canonicalize(report_dir).map_err(|error| {
        format!(
            "report directory not found: {}: {error}",
            report_dir.display()
        )
    })?;
    if !report_dir.is_dir() {
        return Err(format!(
            "report directory not found: {}",
            report_dir.display()
        ));
    }
    let fixtures_dir = normalize_absolute(fixtures_dir);
    if fixtures_dir == report_dir || fixtures_dir.starts_with(&report_dir) {
        return Err("fixtures directory cannot be inside the report directory".into());
    }
    fs::create_dir_all(&fixtures_dir)
        .map_err(|error| format!("cannot create {}: {error}", fixtures_dir.display()))?;
    let recipe_path = recipe_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_recipe_path(project_root));
    let recipe_text = fs::read_to_string(&recipe_path)
        .map_err(|error| format!("cannot read recipe {}: {error}", recipe_path.display()))?;
    let _: toml::Value = toml::from_str(&recipe_text)
        .map_err(|error| format!("invalid recipe {}: {error}", recipe_path.display()))?;
    let recipe_sha256 = sha256_file(&recipe_path)?;
    let recipe_relative =
        pathdiff(&recipe_path, project_root).unwrap_or_else(|| recipe_path.display().to_string());
    let mut payloads: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut listings_ref = Vec::new();
    let mut listing_pages: BTreeMap<String, String> = BTreeMap::new();
    for (name, source, file, url, documents) in LISTING_SOURCES {
        let path = report_dir.join(source);
        if !path.is_file() {
            return Err(format!("missing listing: {}", path.display()));
        }
        let data = fs::read(&path)
            .map_err(|error| format!("cannot read listing {}: {error}", path.display()))?;
        let page = String::from_utf8(data.clone())
            .map_err(|error| format!("listing {} is not UTF-8: {error}", path.display()))?;
        payloads.insert(file.to_string(), data);
        listing_pages.insert(name.to_string(), page.clone());
        listings_ref.push(ReferenceListing {
            name: name.to_string(),
            file: file.to_string(),
            url: url.to_string(),
            documents: documents.iter().map(|id| id.to_string()).collect(),
            rows_total: Some(rows_total(&page) as u64),
        });
    }
    let mut documents = Vec::new();
    for (id, date, listing_name) in DOCUMENT_SOURCES {
        let pdf_name = format!("BOE-B-2026-{id}.pdf");
        let pdf_path = report_dir.join(format!("{id}.pdf"));
        let page_path = report_dir.join(format!("{id}.html"));
        if !pdf_path.is_file() || !page_path.is_file() {
            return Err(format!(
                "missing {id}.pdf or {id}.html in {}",
                report_dir.display()
            ));
        }
        let page_bytes = fs::read(&page_path)
            .map_err(|error| format!("cannot read {}: {error}", page_path.display()))?;
        let page = String::from_utf8_lossy(&page_bytes);
        let title = document_title(&page)?;
        let text = body_text(&page, "textoxslt")?;
        let fields = extract_fields(&recipe_text, &format!("{title} {text}"))?;
        if let Some(listing_name) = listing_name {
            let listing = LISTING_SOURCES
                .iter()
                .find(|entry| entry.0 == listing_name)
                .ok_or_else(|| format!("unknown listing source {listing_name}"))?;
            let listing_path = report_dir.join(listing.1);
            let listing_page = if let Some(page) = listing_pages.get(listing.0) {
                page.clone()
            } else {
                String::from_utf8_lossy(&fs::read(&listing_path).map_err(|error| {
                    format!("cannot read listing {}: {error}", listing_path.display())
                })?)
                .to_string()
            };
            let listed = listing_title(&listing_page, &pdf_name)?;
            if listed != title {
                return Err(format!("listing title differs from notice title for {id}"));
            }
        }
        payloads.insert(
            pdf_name.clone(),
            fs::read(&pdf_path)
                .map_err(|error| format!("cannot read {}: {error}", pdf_path.display()))?,
        );
        documents.push(ReferenceDocument {
            id: id.to_string(),
            date: date.to_string(),
            pdf: pdf_name,
            title,
            fields,
            body_text: text,
        });
    }
    let mut recipe_path_for_ref = recipe_relative;
    if recipe_path_for_ref.contains('\\') {
        recipe_path_for_ref = recipe_path_for_ref.replace('\\', "/");
    }
    let reference = Reference {
        schema: SCHEMA,
        source: SOURCE_NOTE.into(),
        recipe: recipe_path_for_ref,
        recipe_sha256,
        documents,
        listings: listings_ref,
    };
    let reference_value = reference.to_json();
    let reference_bytes = json_bytes_pretty(&reference_value)?;
    fs::write(fixtures_dir.join("reference.json"), &reference_bytes)
        .map_err(|error| format!("cannot write reference.json: {error}"))?;
    let mut files = Map::new();
    for (name, data) in &payloads {
        let target = fixtures_dir.join(name);
        fs::write(&target, data)
            .map_err(|error| format!("cannot write {}: {error}", target.display()))?;
        let mut meta = Map::new();
        meta.insert("bytes".into(), Value::from(data.len() as u64));
        meta.insert("sha256".into(), Value::String(sha256_bytes(data)));
        files.insert(name.clone(), Value::Object(meta));
    }
    let mut reference_meta = Map::new();
    reference_meta.insert("bytes".into(), Value::from(reference_bytes.len() as u64));
    reference_meta.insert(
        "sha256".into(),
        Value::String(sha256_bytes(&reference_bytes)),
    );
    files.insert("reference.json".into(), Value::Object(reference_meta));
    let mut manifest = Map::new();
    manifest.insert("schema".into(), Value::from(SCHEMA));
    manifest.insert("source".into(), Value::String(SOURCE_NOTE.into()));
    manifest.insert("files".into(), Value::Object(files));
    let manifest_bytes = json_bytes_pretty(&Value::Object(manifest))?;
    fs::write(fixtures_dir.join("manifest.json"), manifest_bytes)
        .map_err(|error| format!("cannot write manifest.json: {error}"))?;
    Ok((DOCUMENT_SOURCES.len(), LISTING_SOURCES.len()))
}

fn pathdiff(path: &Path, base: &Path) -> Option<String> {
    let path = normalize_absolute(path);
    let base = normalize_absolute(base);
    path.strip_prefix(base)
        .ok()
        .map(|value| value.display().to_string())
}

pub fn describe(fixtures: &Fixtures) -> String {
    let mut lines = vec![format!(
        "{} documents, {} listings, {} scenarios in {}",
        fixtures.docs.len(),
        fixtures.listings.len(),
        fixtures.scenarios.len(),
        fixtures.root.display()
    )];
    for scenario in &fixtures.scenarios {
        lines.push(format!(
            "  {:<22} {:<7} {}",
            scenario.name, scenario.kind, scenario.path
        ));
    }
    lines.join("\n")
}

pub fn collapse_whitespace(text: &str) -> String {
    collapse(text)
}

fn strip_tags(fragment: &str) -> String {
    static TAGS: OnceLock<Regex> = OnceLock::new();
    let tags = TAGS.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
    let spaced = tags.replace_all(fragment, " ");
    let decoded = html_escape::decode_html_entities(&spaced);
    collapse(&decoded)
}

pub fn document_title(page: &str) -> Result<String> {
    static OPEN: OnceLock<Regex> = OnceLock::new();
    let open_re = OPEN.get_or_init(|| {
        Regex::new(r#"(?i)<([a-z0-9]+)[^>]*class="[^"]*documento-tit[^"]*"[^>]*>"#).unwrap()
    });
    let Some(open) = open_re.captures(page) else {
        return Err("missing documento-tit".into());
    };
    let tag = open.get(1).unwrap().as_str();
    let body_start = open.get(0).unwrap().end();
    let close_re = Regex::new(&format!(r"(?i)</{}>", regex::escape(tag)))
        .map_err(|error| format!("invalid title tag regex: {error}"))?;
    let Some(close) = close_re.find(&page[body_start..]) else {
        return Err("missing documento-tit".into());
    };
    let title = strip_tags(&page[body_start..body_start + close.start()]);
    if title.is_empty() {
        return Err("empty documento-tit".into());
    }
    Ok(title)
}

pub fn listing_title(page: &str, pdf_name: &str) -> Result<String> {
    static ITEM: OnceLock<Regex> = OnceLock::new();
    static PAR: OnceLock<Regex> = OnceLock::new();
    let item_re = ITEM.get_or_init(|| Regex::new(r#"<li[^>]*class="[^"]*dispo[^"]*""#).unwrap());
    let par_re = PAR.get_or_init(|| Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap());
    for item in item_re.split(page).skip(1) {
        if !item.contains(pdf_name) {
            continue;
        }
        if let Some(found) = par_re.captures(item)
            && let Some(body) = found.get(1)
        {
            let title = strip_tags(body.as_str());
            if !title.is_empty() {
                return Ok(title);
            }
        }
    }
    Err(format!("listing row not found for {pdf_name}"))
}

fn rows_total(page: &str) -> usize {
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let item_re = ITEM.get_or_init(|| Regex::new(r#"<li[^>]*class="[^"]*dispo[^"]*""#).unwrap());
    item_re.find_iter(page).count()
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

pub fn body_text(page: &str, target_id: &str) -> Result<String> {
    let bytes = page.as_bytes();
    let mut stack: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut parts: Vec<String> = Vec::new();
    let mut done = false;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            let start = index;
            while index < bytes.len() && bytes[index] != b'<' {
                index += 1;
            }
            if depth > 0 && !done {
                let raw = String::from_utf8_lossy(&bytes[start..index]);
                let decoded = html_escape::decode_html_entities(&raw);
                if !decoded.is_empty() {
                    parts.push(decoded.to_string());
                }
            }
            continue;
        }
        if page[index..].starts_with("<!--") {
            index = page[index + 4..]
                .find("-->")
                .map(|offset| index + 4 + offset + 3)
                .unwrap_or(bytes.len());
            continue;
        }
        if index + 1 < bytes.len() && matches!(bytes[index + 1], b'!' | b'?') {
            index = page[index..]
                .find('>')
                .map(|offset| index + offset + 1)
                .unwrap_or(bytes.len());
            continue;
        }
        let closing = index + 1 < bytes.len() && bytes[index + 1] == b'/';
        let mut cursor = index + if closing { 2 } else { 1 };
        let name_start = cursor;
        while cursor < bytes.len()
            && !bytes[cursor].is_ascii_whitespace()
            && !matches!(bytes[cursor], b'>' | b'/')
        {
            cursor += 1;
        }
        let name = String::from_utf8_lossy(&bytes[name_start..cursor]).to_ascii_lowercase();
        let mut tag_end = cursor;
        let mut quote: Option<u8> = None;
        while tag_end < bytes.len() {
            let byte = bytes[tag_end];
            if let Some(q) = quote {
                if byte == q {
                    quote = None;
                }
            } else if byte == b'"' || byte == b'\'' {
                quote = Some(byte);
            } else if byte == b'>' {
                break;
            }
            tag_end += 1;
        }
        let tag_body_end = tag_end;
        if tag_end < bytes.len() {
            tag_end += 1;
        }
        let self_closing = tag_body_end > index && bytes[tag_body_end - 1] == b'/';
        if closing {
            if !done {
                if depth > 0 && stack.len() == depth && stack.last() == Some(&name) {
                    depth = 0;
                    done = true;
                    stack.pop();
                } else if let Some(position) = stack.iter().rposition(|tag| tag == &name) {
                    stack.truncate(position);
                }
            }
            index = tag_end;
            continue;
        }
        let attrs = &page[cursor..tag_body_end.saturating_sub(if self_closing { 1 } else { 0 })];
        if self_closing {
            index = tag_end;
            continue;
        }
        if VOID.contains(&name.as_str()) {
            index = tag_end;
            continue;
        }
        stack.push(name.clone());
        if depth == 0 && attr_id(attrs) == Some(target_id) {
            depth = stack.len();
        }
        index = tag_end;
    }
    let text = collapse(&parts.join(" "));
    if text.is_empty() {
        return Err(format!("missing #{target_id} text"));
    }
    Ok(text)
}

fn attr_id(attrs: &str) -> Option<&str> {
    let bytes = attrs.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        let start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/' | b'>')
        {
            index += 1;
        }
        let name = &attrs[start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let value = if bytes[index] == b'"' || bytes[index] == b'\'' {
            let quote = bytes[index];
            index += 1;
            let value_start = index;
            while index < bytes.len() && bytes[index] != quote {
                index += 1;
            }
            let value = &attrs[value_start..index];
            if index < bytes.len() {
                index += 1;
            }
            value
        } else {
            let value_start = index;
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            &attrs[value_start..index]
        };
        if name.eq_ignore_ascii_case("id") {
            return Some(value);
        }
    }
    None
}

pub fn recipe_summary(fixtures: &Fixtures) -> Result<String> {
    let captures = recipe_captures(&fixtures.recipe)?;
    let names: Vec<String> = captures.keys().cloned().collect();
    Ok(format!(
        "recipe {} sha256={} captures={}",
        fixtures.recipe_path.display(),
        fixtures.recipe_sha256,
        names.join(",")
    ))
}

pub fn canonical_pretty(data: &Value) -> Result<String> {
    String::from_utf8(json_bytes_pretty(data)?)
        .map_err(|error| format!("invalid utf8 json: {error}"))
}

pub fn canonical_compact(data: &Value) -> Result<String> {
    canonical_json(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_root() -> PathBuf {
        default_project_root()
    }

    fn repo_fixtures() -> Fixtures {
        let root = repo_root();
        load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap()
    }

    #[test]
    fn loads_and_verifies_frozen_fixtures() {
        let fixtures = repo_fixtures();
        assert_eq!(fixtures.docs.len(), 5);
        assert_eq!(fixtures.listings.len(), 2);
        assert_eq!(fixtures.scenarios.len(), 7);
        assert_eq!(fixtures.docs[0].fields["expediente"], "2026N1073056");
        assert_eq!(fixtures.scenarios[0].name, "list-2026-09-29");
        assert!(fixtures.scenario("pdf-35459").is_some());
        verify_reference(&fixtures).unwrap();
    }

    #[test]
    fn missing_fixture_fails() {
        let temp = tempfile::tempdir().unwrap();
        let root = repo_root();
        assert!(load_fixtures(temp.path(), &root, None, true).is_err());
    }

    #[test]
    fn body_text_ignores_void_tags() {
        let page = r#"<div id="textoxslt"><p>uno<br>dos</p><img src="x"><div>tres</div></div><p>fuera</p>"#;
        assert_eq!(body_text(page, "textoxslt").unwrap(), "uno dos tres");
    }

    #[test]
    fn document_title_and_listing_title_helpers() {
        let page = r#"<h1 class="documento-tit"><span>Anuncio</span> de prueba</h1>"#;
        assert_eq!(document_title(page).unwrap(), "Anuncio de prueba");
        let listing = r#"<ul><li class="dispo"><p>Anuncio de prueba</p><a class="puntoPDF" href="/x/BOE-B-2026-1.pdf">PDF</a></li></ul>"#;
        assert_eq!(
            listing_title(listing, "BOE-B-2026-1.pdf").unwrap(),
            "Anuncio de prueba"
        );
        assert!(listing_title(listing, "missing.pdf").is_err());
    }

    #[test]
    fn synthetic_import_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let report = temp.path().join("report");
        let fixtures_dir = temp.path().join("fixtures");
        fs::create_dir_all(&report).unwrap();
        let recipe = report.join("recipe.toml");
        let recipe_text = r#"
item = "li.dispo"
filter = "(?i)Canarias"
pdf = "pdf"
[fields]
titulo = "p"
pdf = ".puntoPDF a@href"
[captures]
expediente = 'Expediente:\s*([^ ]+?)\. '
valor_estimado_eur = 'Valor estimado:\s*([0-9.,]+) euros'
plazo = 'Hasta las (\d\d:\d\d horas del \d{1,2} de [a-z]+ de \d{4})'
"#;
        fs::write(&recipe, recipe_text).unwrap();
        for (id, date, _) in DOCUMENT_SOURCES {
            let title = format!("Anuncio de licitación de: Organismo Canarias {id}.");
            let body = format!(
                "Expediente: EXP-{id}. Valor estimado: 1.234,56 euros. Hasta las 10:00 horas del 1 de enero de 2026."
            );
            let page = format!(
                r#"<html><body><h1 class="documento-tit">{title}</h1><div id="textoxslt"><p>{body}</p></div></body></html>"#
            );
            fs::write(report.join(format!("{id}.html")), page).unwrap();
            fs::write(
                report.join(format!("{id}.pdf")),
                format!("%PDF-1.4 synthetic {id}"),
            )
            .unwrap();
            let _ = date;
        }
        for (name, source, _file, url, documents) in LISTING_SOURCES {
            let mut items = String::new();
            for doc_id in documents {
                let date = DOCUMENT_SOURCES
                    .iter()
                    .find(|entry| entry.0 == *doc_id)
                    .map(|entry| entry.1)
                    .unwrap();
                let title = format!("Anuncio de licitación de: Organismo Canarias {doc_id}.");
                let href = format!(
                    "/boe/dias/{}/pdfs/BOE-B-2026-{doc_id}.pdf",
                    date.replace('-', "/")
                );
                items.push_str(&format!(
                    r#"<li class="dispo"><p>{title}</p><span class="puntoPDF"><a href="{href}">PDF</a></span></li>"#
                ));
            }
            let page = format!("<html><body><ul>{items}</ul></body></html>");
            fs::write(report.join(source), page).unwrap();
            let _ = (name, url);
        }
        let (docs, listings) =
            import_report(&report, &fixtures_dir, &report, Some(&recipe)).unwrap();
        assert_eq!((docs, listings), (5, 2));
        let loaded = load_fixtures(&fixtures_dir, &report, Some(&recipe), true).unwrap();
        assert_eq!(loaded.scenarios.len(), 7);
    }
}
