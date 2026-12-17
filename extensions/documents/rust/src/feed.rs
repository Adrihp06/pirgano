use crate::cli::Options;
use crate::error::{Failure, Result};
use crate::input::read_all;
use crate::xml::{Element, child, get_attr, local, parse_xml, text_of};
use flate2::read::MultiGzDecoder;
use serde_json::{Map, Value};
use std::io::{Cursor, Read};

const ATOM: &str = "http://www.w3.org/2005/Atom";
const DUBLIN_DATE: &str = "{http://purl.org/dc/elements/1.1/}date";
const DUBLIN_CREATOR: &str = "{http://purl.org/dc/elements/1.1/}creator";
const CONTENT_ENCODED: &str = "{http://purl.org/rss/1.0/modules/content/}encoded";

fn atom_tag(local: &str) -> String {
    format!("{{{ATOM}}}{local}")
}

fn atom_link(element: &Element) -> Option<String> {
    let link_tag = atom_tag("link");
    for link in &element.children {
        if link.tag == link_tag && get_attr(link, "rel").unwrap_or("alternate") == "alternate" {
            return get_attr(link, "href").map(|v| v.to_string());
        }
    }
    None
}

fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(v) = value {
        map.insert(key.to_string(), Value::String(v));
    }
}

fn rss_item(item: &Element) -> Value {
    let mut obj = Map::new();
    insert_opt(&mut obj, "title", text_of(child(item, &["title"])));
    let link = text_of(child(item, &["link"])).or_else(|| atom_link(item));
    insert_opt(&mut obj, "link", link);
    insert_opt(&mut obj, "id", text_of(child(item, &["guid"])));
    insert_opt(
        &mut obj,
        "published",
        text_of(child(item, &["pubDate", DUBLIN_DATE])),
    );
    insert_opt(
        &mut obj,
        "author",
        text_of(child(item, &["author", DUBLIN_CREATOR])),
    );
    insert_opt(
        &mut obj,
        "summary",
        text_of(child(item, &["description", CONTENT_ENCODED])),
    );
    Value::Object(obj)
}

fn atom_item(entry: &Element) -> Value {
    let author = child(entry, &["author"]).and_then(|a| text_of(child(a, &["name"])));
    let mut obj = Map::new();
    insert_opt(&mut obj, "title", text_of(child(entry, &["title"])));
    insert_opt(&mut obj, "link", atom_link(entry));
    insert_opt(&mut obj, "id", text_of(child(entry, &["id"])));
    insert_opt(&mut obj, "published", text_of(child(entry, &["published"])));
    insert_opt(&mut obj, "updated", text_of(child(entry, &["updated"])));
    insert_opt(&mut obj, "author", author);
    insert_opt(
        &mut obj,
        "summary",
        text_of(child(entry, &["summary", "content"])),
    );
    Value::Object(obj)
}

fn sitemap_item(entry: &Element) -> Value {
    let mut obj = Map::new();
    for key in ["loc", "lastmod", "changefreq", "priority"] {
        insert_opt(&mut obj, key, text_of(child(entry, &[key])));
    }
    Value::Object(obj)
}

fn gzip_decompress(data: &[u8], limit: u64) -> Result<Vec<u8>> {
    let decoder = MultiGzDecoder::new(Cursor::new(data));
    let mut out = Vec::new();
    let mut limited = decoder.take(limit.saturating_add(1));
    if let Err(err) = limited.read_to_end(&mut out) {
        return Err(Failure::new(
            "invalid_input",
            format!("bad gzip data: {err}"),
        ));
    }
    Ok(out)
}

pub fn command_feed(file: &str, opts: &Options) -> Result<(String, Value, Vec<String>, bool)> {
    let mut data = read_all(file, opts)?;
    if data.len() >= 2 && data[0] == 0x1f && data[1] == 0x8b {
        data = gzip_decompress(&data, opts.max_member_bytes)?;
    }
    if data.len() as u64 > opts.max_member_bytes {
        return Err(Failure::limit(format!(
            "feed is larger than {} bytes",
            opts.max_member_bytes
        )));
    }
    let root = parse_xml(&data, opts.max_elements)?;
    let name = local(&root.tag).to_string();
    let mut title: Option<String> = None;
    let mut link: Option<String> = None;
    let kind: String;
    let elements: Vec<&Element>;
    let maker: fn(&Element) -> Value;
    if name == "rss" || name == "RDF" {
        let channel = match root.children.iter().find(|e| local(&e.tag) == "channel") {
            Some(c) => c,
            None => {
                return Err(Failure::new("invalid_document", "feed has no channel"));
            }
        };
        title = text_of(child(channel, &["title"]));
        link = text_of(child(channel, &["link"]));
        let holder = if name == "rss" { channel } else { &root };
        kind = if name == "rss" {
            "rss".to_string()
        } else {
            "rss1".to_string()
        };
        elements = holder
            .children
            .iter()
            .filter(|e| local(&e.tag) == "item")
            .collect();
        maker = rss_item;
    } else if root.tag == atom_tag("feed") {
        title = text_of(child(&root, &["title"]));
        link = atom_link(&root);
        kind = "atom".to_string();
        let entry_tag = atom_tag("entry");
        elements = root
            .children
            .iter()
            .filter(|e| e.tag == entry_tag)
            .collect();
        maker = atom_item;
    } else if name == "urlset" || name == "sitemapindex" {
        kind = if name == "urlset" {
            "sitemap".to_string()
        } else {
            "sitemap_index".to_string()
        };
        let wanted = if name == "urlset" { "url" } else { "sitemap" };
        elements = root
            .children
            .iter()
            .filter(|e| local(&e.tag) == wanted)
            .collect();
        maker = sitemap_item;
    } else {
        return Err(Failure::new(
            "unsupported_format",
            format!("not a feed or sitemap: <{name}>"),
        ));
    }
    let total_items = elements.len();
    let mut items: Vec<Value> = Vec::new();
    for element in elements.iter().take(opts.max_items) {
        items.push(maker(element));
    }
    let truncated = total_items > opts.max_items;
    let mut result = Map::new();
    result.insert(
        "title".into(),
        match title {
            Some(v) => Value::String(v),
            None => Value::Null,
        },
    );
    result.insert(
        "link".into(),
        match link {
            Some(v) => Value::String(v),
            None => Value::Null,
        },
    );
    result.insert("total_items".into(), Value::from(total_items));
    result.insert("items".into(), Value::Array(items));
    Ok((kind, Value::Object(result), Vec::new(), truncated))
}
