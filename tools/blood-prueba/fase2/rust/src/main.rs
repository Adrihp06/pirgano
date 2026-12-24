#[cfg(feature = "arena")]
mod arena;
mod cache;
mod mcp;
mod page;

#[cfg(feature = "arena")]
use arena::{read_page, sanitize_hidden_html};
use page::Page;
#[cfg(not(feature = "arena"))]
use page::{read_page, sanitize_hidden_html};
use std::io::Write;
use std::time::{Duration, Instant};

pub struct Options {
    sources: Vec<String>,
    selector: String,
    kind: String,
    cache: String,
    repeat: usize,
    threads: usize,
    quiet: bool,
    html: bool,
    mcp: bool,
}

fn options() -> Options {
    let mut o = Options {
        sources: Vec::new(),
        selector: "main".into(),
        kind: "text/html".into(),
        cache: String::new(),
        repeat: 1,
        threads: 0,
        quiet: false,
        html: false,
        mcp: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--selector" => o.selector = args.next().unwrap_or_default(),
            "--type" => o.kind = args.next().unwrap_or_default(),
            "--cache" => o.cache = args.next().unwrap_or_default(),
            "--repeat" => o.repeat = args.next().and_then(|n| n.parse().ok()).unwrap_or(1),
            "--threads" => o.threads = args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
            "--html" => o.html = true,
            "--quiet" => o.quiet = true,
            "--mcp" => o.mcp = true,
            _ => o.sources.push(a),
        }
    }
    o
}

/// The HTTP client is built on first use: reading files must not pay for it.
#[derive(Default)]
pub struct Net(Option<reqwest::blocking::Client>);

fn load(source: &str, kind: &str, net: &mut Net) -> Result<(Vec<u8>, String), String> {
    if !source.starts_with("http://") && !source.starts_with("https://") {
        return std::fs::read(source).map(|b| (b, kind.to_string())).map_err(|e| format!("{source}: {e}"));
    }
    let failed = |e: reqwest::Error| format!("{source}: {e}");
    if net.0.is_none() {
        let client = reqwest::blocking::Client::builder()
            .user_agent("Mozilla/5.0 (compatible; page-reader/1.0)")
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(failed)?;
        net.0 = Some(client);
    }
    let client = net.0.as_ref().expect("client");
    let r = client.get(source).header("Accept", "text/html,*/*;q=0.8").send().map_err(failed)?;
    if r.status().as_u16() >= 400 {
        return Err(format!("{source}: HTTP {}", r.status().as_u16()));
    }
    let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(r, 16 * 1024 * 1024), &mut body)
        .map_err(|e| format!("{source}: {e}"))?;
    Ok((body, kind))
}

/// Read one source through the cache.
fn read_source(source: &str, selector: &str, o: &Options, net: &mut Net) -> Result<Page, String> {
    let key = format!("{source}\n{selector}");
    if let Some(p) = cache::find(&o.cache, &key) {
        return Ok(p);
    }
    let (body, kind) = load(source, &o.kind, net)?;
    let page = read_page(&page::decode_text(&body, &kind), selector).ok_or_else(|| format!("bad selector: {selector}"))?;
    if !o.cache.is_empty() {
        cache::keep(&o.cache, &key, &page_json(source, &page));
    }
    Ok(page)
}

fn page_json(url: &str, p: &Page) -> String {
    serde_json::json!({"url": url, "title": p.title, "content": p.markdown}).to_string()
}

/// Read every file on `threads` workers, each `repeat` times; print the nanoseconds of the whole.
fn crowd(o: &Options) {
    let bodies: Vec<Vec<u8>> = o.sources.iter().map(|s| std::fs::read(s).expect("read")).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let jobs = o.repeat * bodies.len();
    let from = Instant::now();
    let total: usize = std::thread::scope(|s| {
        let workers: Vec<_> = (0..o.threads)
            .map(|_| {
                s.spawn(|| {
                    let mut sum = 0;
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= jobs {
                            return sum;
                        }
                        let text = page::decode_text(&bodies[i % bodies.len()], &o.kind);
                        sum += read_page(&text, &o.selector).map_or(0, |p| p.markdown.len());
                    }
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    eprintln!("{} {total}", from.elapsed().as_nanos());
}

fn run(o: &Options) -> Result<(), String> {
    let mut out = std::io::stdout();
    let mut net = Net::default();
    let failed = |e: std::io::Error| e.to_string();
    for (n, source) in o.sources.iter().enumerate() {
        // Several pages come out separated by NUL.
        if n > 0 {
            out.write_all(b"\0").map_err(failed)?;
        }
        if o.html {
            let (body, kind) = load(source, &o.kind, &mut net)?;
            out.write_all(sanitize_hidden_html(&page::decode_text(&body, &kind)).as_bytes()).map_err(failed)?;
            continue;
        }
        for k in 0..o.repeat {
            let from = Instant::now();
            let page = read_source(source, &o.selector, o, &mut net)?;
            if o.quiet {
                eprintln!("{}", from.elapsed().as_nanos());
            } else if k == 0 {
                out.write_all(page.markdown.as_bytes()).map_err(failed)?;
            }
        }
    }
    out.flush().map_err(failed)
}

fn main() {
    let o = options();
    if o.threads > 0 {
        return crowd(&o);
    }
    let done = if o.mcp { mcp::serve(&o) } else { run(&o) };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
