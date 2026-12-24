//! A page or PDF that breaks its parser is one failed read, never the end of the process.
//!
//! CI runs this file against an executable built with the release profile, because `panic` is
//! a profile setting: with `abort` these reads pass in a debug build and end a release one.

mod common;

use common::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const PAGE: &str = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>/XObject<</X 5 0 R>>>>>>";
const TEXT: &str = "BT /F1 12 Tf 50 700 Td (some words) Tj ET";

fn stream(entries: &str, data: &str) -> String {
    format!(
        "<<{entries}/Length {}>>stream\n{data}\nendstream",
        data.len()
    )
}

fn hostile() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let pdf = |page: &str, contents: &str, rest: &[String]| {
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            page.to_owned(),
            stream("", contents),
        ];
        objects.extend_from_slice(rest);
        pdf_from(&objects)
    };
    let font = |entries: &str| format!("<</Type/Font{entries}>>");
    let nested = "[".repeat(100_000);
    let words = "<p>some ordinary words</p>".repeat(20);
    let japanese = "長い段落です。".repeat(50_000);
    let wide = format!(
        "<tr><th>a</th></tr><tr><td>{}</td></tr>{}",
        "long ".repeat(6000),
        "<tr><td>b</td></tr>".repeat(3000)
    );
    let spans = "<tr><td>a</td><td>b</td></tr><tr><td colspan=9999999999>c</td></tr>";
    let merged =
        "<tr><td rowspan=65534>x</td><td colspan=1000 rowspan=0>9-17</td></tr>".repeat(5000);
    let gaps = format!(
        "<tr>{}<td rowspan=65534>z</td></tr>{}",
        "<td>a".repeat(10_000),
        "<tr><td>a".repeat(10_000)
    );
    vec![
        // Tables that need memory for cells they do not have.
        (
            "wide-table",
            "text/html",
            format!("<main>{words}<table>{wide}</table></main>").into_bytes(),
        ),
        (
            "wide-span",
            "text/html",
            format!("<main>{words}<table>{spans}</table></main>").into_bytes(),
        ),
        (
            "merged-cells",
            "text/html",
            format!("<main>{words}<table>{merged}</table></main>").into_bytes(),
        ),
        (
            "gaps-before-a-merged-cell",
            "text/html",
            format!("<main>{words}<table>{gaps}</table></main>").into_bytes(),
        ),
        // Panics.
        (
            "long-japanese-paragraph",
            "text/html",
            format!("<main>{words}<p>{japanese}</p></main>").into_bytes(),
        ),
        (
            "no-media-box",
            "application/pdf",
            pdf("<</Type/Page/Parent 2 0 R/Contents 4 0 R>>", "", &[]),
        ),
        (
            "composite-font",
            "application/pdf",
            pdf(PAGE, TEXT, &[font("/Subtype/Type0/BaseFont/X")]),
        ),
        (
            "font-widths",
            "application/pdf",
            pdf(
                PAGE,
                TEXT,
                &[font(
                    "/Subtype/Type1/BaseFont/X/FirstChar 1/LastChar 9/Widths[1 2]",
                )],
            ),
        ),
        // Unbounded recursion.
        (
            "form-in-itself",
            "application/pdf",
            pdf(
                PAGE,
                "/X Do",
                &[stream(
                    "/Type/XObject/Subtype/Form/Resources<</XObject<</X 5 0 R>>>>",
                    "/X Do",
                )],
            ),
        ),
        (
            "nested-character-map",
            "application/pdf",
            pdf(
                PAGE,
                TEXT,
                &[
                    font("/Subtype/Type1/BaseFont/Helvetica/ToUnicode 6 0 R"),
                    stream("", &nested),
                ],
            ),
        ),
        (
            "nested-inline",
            "text/html",
            format!("<main>{words}{}{words}", "<b><i>".repeat(20_000)).into_bytes(),
        ),
    ]
}

/// Each form draws the next one twice, 60 levels deep. Nothing overflows and nothing ends.
fn endless() -> Vec<u8> {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        PAGE.to_owned(),
        stream("", "/X Do"),
    ];
    for next in 6..66 {
        let entries = format!(
            "/Type/XObject/Subtype/Form/BBox[0 0 1 1]/Resources<</XObject<</X {next} 0 R>>>>"
        );
        objects.push(stream(&entries, "/X Do /X Do"));
    }
    let last = "/Type/XObject/Subtype/Form/BBox[0 0 1 1]/Resources<<>>";
    objects.push(stream(last, "q Q"));
    pdf_from(&objects)
}

/// Pages of 64 KB to 5 MB that take the libraries minutes, hours or any amount of memory.
fn endless_page(n: usize) -> String {
    let times = |text: &str, bytes: usize| text.repeat(bytes / text.len());
    let numbered = |open: &str, count: usize| -> String {
        (0..count).map(|i| format!("{open}{i}>")).collect()
    };
    let (open, close) = ("<main><p>some ordinary words</p>", "</main>");
    let body = match n % 8 {
        0 => times("<p></p>\n", 512 << 10),
        1 => times("<p></p>", 512 << 10),
        2 => times("<div><p>a</p>", 5 << 20),
        3 => times("<section>", 1 << 20),
        // Each paragraph opens all of them again.
        4 => numbered("<b a", 5_000) + &times("<p>a", 32 << 10),
        5 => numbered("<font a", 40_000) + &times("<p>a", 4 << 20),
        6 => {
            let names: String = (0..500_000).map(|i| format!(" a{i}")).collect();
            format!("<svg><title/></svg><p{names}>a</p>")
        }
        _ => times("<div></body><!--x-->", 4 << 20),
    };
    format!("{open}{body}{close}")
}

/// 200 KB that stand for 26 MB of text: the font writes 128 letters for each one.
fn inflated() -> Vec<u8> {
    let map = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <61> <{}> endbfchar endcmap end end",
        "0041".repeat(128)
    );
    pdf_from(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        PAGE.into(),
        stream("", &TEXT.replace("some words", &"a".repeat(200 << 10))),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/ToUnicode 6 0 R>>".into(),
        stream("", &map),
    ])
}

fn site() -> TestServer {
    let files = hostile();
    TestServer::start(move |request| {
        let name = request.path.trim_start_matches('/');
        let name = name.split('?').next().unwrap();
        if let Some((_, kind, body)) = files.iter().find(|(file, ..)| *file == name) {
            return HttpResponse::new(200, body.clone()).header("Content-Type", *kind);
        }
        if let Some(shape) = name.strip_prefix("endless-page-") {
            let page = endless_page(shape.parse().unwrap());
            return HttpResponse::new(200, page).header("Content-Type", "text/html");
        }
        match name {
            "good" => HttpResponse::new(200, sample_pdf("12345 and enough words to be a page"))
                .header("Content-Type", "application/pdf"),
            "shifted.pdf" => {
                let pdf = sample_pdf("12345 and enough words to be a page");
                HttpResponse::new(200, [b"\n\n".to_vec(), pdf].concat())
                    .header("Content-Type", "application/octet-stream")
            }
            "endless" => {
                HttpResponse::new(200, endless()).header("Content-Type", "application/pdf")
            }
            "inflated" => {
                HttpResponse::new(200, inflated()).header("Content-Type", "application/pdf")
            }
            "page" => HttpResponse::new(200, "<main><p>ordinary words</p></main>")
                .header("Content-Type", "text/html"),
            _ => HttpResponse::new(404, Vec::new()),
        }
    })
}

// The release workflow points this at the packaged executable.
fn bin() -> String {
    std::env::var("PIRGANO_TEST_BIN").unwrap_or_else(|_| BIN.to_owned())
}

fn pirgano(root: &Path) -> Command {
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=1000\nmax_concurrency=1\n",
    )
    .unwrap();
    let mut cmd = Command::new(bin());
    isolated_env(&mut cmd, root);
    cmd.env("PIRGANO_KEYLESS", "1")
        .env("PIRGANO_CACHE_DIR", root.join("cache"))
        .arg("-c")
        .arg(config);
    cmd
}

/// Broken files are reported as such. Nested pages are cut to a readable depth.
fn check(name: &str, kind: &str, page: &Value) {
    let content = page["content"].as_str().unwrap_or_default();
    if kind == "application/pdf" {
        assert_eq!(page["status"], "error", "{name}: {page}");
    } else {
        assert_eq!(page["status"], "ok", "{name}: {:?}", page["error"]);
        assert!(content.contains("ordinary words"), "{name}");
        assert!(content.len() < 2 << 20, "{name}: {}", content.len());
    }
}

#[test]
fn one_shot_reads_report_the_page() {
    let (site, tmp) = (site(), TempDir::new("hostile-fetch"));
    let mut cmd = pirgano(tmp.path());
    cmd.args(["fetch", "--json"]);
    let files = hostile();
    for (name, ..) in &files {
        cmd.arg(site.url(&format!("/{name}")));
    }
    let output = cmd.arg(site.url("/good")).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {stderr}", output.status);
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let pages = answer["pages"].as_array().unwrap();
    assert_eq!(pages.len(), files.len() + 1);
    for ((name, kind, _), page) in files.iter().zip(pages) {
        check(name, kind, page);
    }
    let last = pages.last().unwrap();
    assert_eq!(last["status"], "ok", "{last}");
    assert!(last["content"].as_str().unwrap().contains("12345"));
    // The failures leave a trace.
    assert!(stderr.contains("the PDF reader failed"), "{stderr}");
}

/// A server and its address.
fn serve(root: &Path) -> (ChildGuard, String) {
    let addr = format!("127.0.0.1:{}", free_port());
    let mut cmd = pirgano(root);
    cmd.args(["serve", "--bind", &addr])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let server = ChildGuard::new(cmd.spawn().unwrap());
    for _ in 0..200 {
        if http_request(&addr, "GET", "/health", &[], &[]).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    (server, addr)
}

fn fetch(addr: &str, site: &TestServer, name: &str) -> Value {
    let body = json!({"urls": [site.url(&format!("/{name}"))]}).to_string();
    let headers = [("Content-Type", "application/json")];
    let (status, body) =
        http_response(addr, "POST", "/v1/fetch", &headers, body.as_bytes()).expect(name);
    assert_eq!(status, 200, "{name}");
    serde_json::from_str::<Value>(&body).unwrap()["pages"][0].clone()
}

#[test]
fn the_http_server_keeps_answering() {
    let (site, tmp) = (site(), TempDir::new("hostile-serve"));
    let (mut server, addr) = serve(tmp.path());
    let read = |name: &str| fetch(&addr, &site, name);
    for (name, kind, _) in hostile() {
        check(name, kind, &read(name));
    }
    let inflated = read("inflated");
    assert_eq!(inflated["status"], "error");
    let error = inflated["error"].as_str().unwrap_or_default();
    assert!(error.contains("exceeds 16 MB"), "{error}");
    // With a single permit, this also proves that every failed read returned it.
    assert_eq!(read("good")["status"], "ok");
    assert!(server.child_mut().try_wait().unwrap().is_none());
}

/// Well under the 20 seconds that an endless file may take, so somebody stopped it.
const PROMPT: Duration = Duration::from_secs(10);

/// Ask for a page and do not read the answer.
fn request(addr: &str, address: &str) -> TcpStream {
    let body = json!({"urls": [address]}).to_string();
    let mut request = TcpStream::connect(addr).unwrap();
    write!(
        request,
        "POST /v1/fetch HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    request
}

/// There is a single permit, so one read that went on would keep all the others waiting.
#[test]
fn endless_pages_stop_with_the_requests_that_wanted_them() {
    let (site, tmp) = (site(), TempDir::new("hostile-leave-page"));
    let (_server, addr) = serve(tmp.path());
    assert_eq!(fetch(&addr, &site, "page")["status"], "ok");
    for n in 0..8 {
        let request = request(&addr, &site.url(&format!("/endless-page-{n}")));
        thread::sleep(Duration::from_millis(1500));
        drop(request);
        let start = Instant::now();
        // Another address each time, or it comes from the cache.
        let page = fetch(&addr, &site, &format!("page?{n}"));
        assert_eq!(page["status"], "ok", "{n}");
        assert!(start.elapsed() < PROMPT, "{n}: {:?}", start.elapsed());
    }
}

#[test]
fn endless_pages_are_failed_reads() {
    let (site, tmp) = (site(), TempDir::new("hostile-wait-page"));
    let mut cmd = pirgano(tmp.path());
    let addresses = ["/endless-page-0", "/page"].map(|path| site.url(path));
    let output = cmd.args(["fetch", "--json"]).args(addresses).output();
    let answer: Value = serde_json::from_slice(&output.unwrap().stdout).unwrap();
    let page = &answer["pages"][0];
    assert_eq!(page["status"], "error");
    let error = page["error"].as_str().unwrap_or_default();
    assert!(error.contains("the page was not read in time"), "{error}");
    assert_eq!(answer["pages"][1]["status"], "ok");
}

#[test]
fn endless_pdfs_stop_with_the_requests_that_wanted_them() {
    let (site, tmp) = (site(), TempDir::new("hostile-leave"));
    let (_server, addr) = serve(tmp.path());
    // As many as can be read at once.
    let requests: Vec<_> = (0..2)
        .map(|n| request(&addr, &site.url(&format!("/endless?{n}"))))
        .collect();
    thread::sleep(Duration::from_millis(1500));
    let start = Instant::now();
    // The only general permit is free while they are read.
    assert_eq!(fetch(&addr, &site, "page")["status"], "ok");
    drop(requests);
    assert_eq!(fetch(&addr, &site, "good")["status"], "ok");
    assert!(start.elapsed() < PROMPT, "{:?}", start.elapsed());
}

#[test]
fn endless_pdfs_stop_with_the_mcp_call_and_with_its_client() {
    let (site, tmp) = (site(), TempDir::new("hostile-cancel"));
    let mut cmd = pirgano(tmp.path());
    cmd.arg("mcp");
    let mut client = McpClient::start(&mut cmd, Duration::from_secs(20)).unwrap();
    let ask = |client: &mut McpClient, id: u64| {
        let arguments = json!({"url": site.url(&format!("/endless?{id}"))});
        let params = json!({"name": "web_fetch", "arguments": arguments});
        client
            .send(&json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params}))
            .unwrap();
    };
    ask(&mut client, 101);
    ask(&mut client, 102);
    thread::sleep(Duration::from_millis(1500));
    let start = Instant::now();
    for id in [101, 102] {
        client
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}))
            .unwrap();
    }
    let good = client.call_tool("web_fetch", json!({"url": site.url("/good")}));
    assert!(good.unwrap().contains("12345"));
    assert!(start.elapsed() < PROMPT, "{:?}", start.elapsed());

    ask(&mut client, 103);
    thread::sleep(Duration::from_millis(1500));
    assert!(client.close(PROMPT).is_some(), "still reading for nobody");
}

/// A script that sends its requests and closes the input still gets the answers.
#[test]
fn piped_mcp_requests_are_answered_after_the_input_ends() {
    let (site, tmp) = (site(), TempDir::new("hostile-pipe"));
    let call = |id: u64, name: &str| {
        let arguments = json!({"url": site.url(&format!("/{name}"))});
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "web_fetch", "arguments": arguments}})
    };
    let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "pipe", "version": "1"}});
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        call(2, "endless"),
        call(3, "good"),
    ];
    let mut process = pirgano(tmp.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let mut stdin = process.stdin.take().unwrap();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    // This waits for the end of stderr too, which the readers inherit.
    let output = process.wait_with_output().unwrap();
    assert!(start.elapsed() < PROMPT, "{:?}", start.elapsed());
    let answers = String::from_utf8_lossy(&output.stdout);
    let good = answers
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|answer| answer["id"] == 3)
        .unwrap_or_else(|| panic!("no answer: {answers}"));
    assert!(good.to_string().contains("12345"), "{good}");
}

#[test]
fn no_reader_outlives_a_killed_process() {
    let (site, tmp) = (site(), TempDir::new("hostile-kill"));
    for name in ["/endless", "/endless-page-0"] {
        let mut cmd = pirgano(tmp.path());
        cmd.args(["fetch", &site.url(name)])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut process = cmd.spawn().unwrap();
        thread::sleep(Duration::from_millis(1500));
        assert!(process.try_wait().unwrap().is_none(), "{name}");
        process.kill().unwrap();
        process.wait().unwrap();
        // The reader inherited this pipe, which ends with the last process that has it.
        let start = Instant::now();
        let _ = process.stderr.take().unwrap().read_to_end(&mut Vec::new());
        assert!(start.elapsed() < PROMPT, "{name}: {:?}", start.elapsed());
    }
}

/// Starting one costs more than reading a small page.
#[test]
fn a_reader_of_pages_reads_until_its_input_ends() {
    let mut child = Command::new(bin())
        .arg("__read-html")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut read = |html: &str| {
        let job = json!({"Directory": {"page": "https://example.org/", "filter": null}});
        for part in [&job.to_string(), html] {
            stdin.write_all(&(part.len() as u64).to_le_bytes()).unwrap();
            stdin.write_all(part.as_bytes()).unwrap();
        }
        let mut size = [0; 8];
        stdout.read_exact(&mut size).unwrap();
        let mut answer = vec![0; u64::from_le_bytes(size) as usize];
        stdout.read_exact(&mut answer).unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    };
    for name in ["first", "second"] {
        let answer = read(&format!("<a href='/{name}'>{name}</a>"));
        assert!(
            answer.contains(&format!("https://example.org/{name}")),
            "{answer}"
        );
    }
    #[cfg(target_os = "linux")]
    {
        let limits = std::fs::read_to_string(format!("/proc/{}/limits", child.id())).unwrap();
        let memory = limits.lines().find(|l| l.starts_with("Max address space"));
        assert!(!memory.unwrap().contains("unlimited"), "{limits}");
    }
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn a_reader_limits_itself() {
    let read = |millis: &str| {
        let pdf = endless();
        let mut child = Command::new(bin())
            .args(["__read-pdf", "text", &pdf.len().to_string(), millis])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&pdf).unwrap();
        (child, stdin)
    };
    let (mut child, _stdin) = read("300");
    assert_eq!(child.wait().unwrap().code(), Some(3));

    let (mut child, stdin) = read("60000");
    thread::sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none());
    #[cfg(target_os = "linux")]
    {
        let limits = std::fs::read_to_string(format!("/proc/{}/limits", child.id())).unwrap();
        let has = |name, value| {
            let line = limits.lines().find(|line| line.starts_with(name)).unwrap();
            line.split_whitespace()
                .filter(|word| *word == value)
                .count()
                == 2
        };
        assert!(has("Max address space", "536870912"), "{limits}");
        assert!(has("Max core file size", "0"), "{limits}");
    }
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(1));
}

#[test]
fn the_mcp_server_keeps_answering() {
    let (site, tmp) = (site(), TempDir::new("hostile-mcp"));
    let mut cmd = pirgano(tmp.path());
    cmd.arg("mcp");
    let mut client = McpClient::start(&mut cmd, Duration::from_secs(20)).unwrap();
    for (name, kind, _) in hostile() {
        let answer = client.call_tool("web_fetch", json!({"url": site.url(&format!("/{name}"))}));
        match answer {
            Ok(text) => assert!(
                kind == "text/html" && text.contains("ordinary words"),
                "{name}"
            ),
            Err(ToolCallError::Tool(_)) => assert_eq!(kind, "application/pdf", "{name}"),
            Err(error) => panic!("{name}: {error}"),
        }
    }
    let good = client.call_tool("web_fetch", json!({"url": site.url("/good")}));
    assert!(good.unwrap().contains("12345"));
}

#[cfg(feature = "scrape")]
#[test]
fn scraping_reports_the_document() {
    let (site, tmp) = (site(), TempDir::new("hostile-scrape"));
    let recipe = tmp.path().join("recipe.toml");
    std::fs::write(
        &recipe,
        "item='li'\npdf='doc'\nfast_pdf=true\n[fields]\ndoc='a@href'\n[captures]\ntotal='Total: ([0-9]+)'\n",
    )
    .unwrap();
    let run = |name: &str, args: &[&str]| {
        let mut cmd = pirgano(tmp.path());
        cmd.args(["scrape", &site.url(&format!("/{name}"))])
            .args(args);
        let output = cmd.output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text).into_owned();
        (output.status.code(), text)
    };
    let recipe = ["--recipe", recipe.to_str().unwrap()];
    for (name, kind, _) in hostile() {
        let (code, text) = run(name, &["--auto"]);
        assert_eq!(code, Some(0), "{name}: {text}");
        if kind == "application/pdf" {
            assert!(text.contains("no readable PDF text"), "{name}: {text}");
            let (code, text) = run(name, &recipe);
            assert_eq!(code, Some(1), "{name}: {text}");
            assert!(text.contains("no readable PDF text"), "{name}: {text}");
        }
    }
    // The second one has other bytes before its header.
    for name in ["good", "shifted.pdf"] {
        let (code, text) = run(name, &recipe);
        assert_eq!(code, Some(0), "{name}: {text}");
        assert!(text.contains("\"total\":\"12345\""), "{name}: {text}");
    }
}

/// `places-batch --sources`: each broken page costs its own place and nothing else.
#[test]
fn a_batch_of_places_goes_past_every_broken_page() {
    let nested = |open: &str, times: usize| {
        let words = "<p>Rowan Castle, some ordinary words by Lakeside</p>".repeat(20);
        format!(
            "<title>Rowan Castle</title>{words}{}{words}",
            open.repeat(times)
        )
        .into_bytes()
    };
    let index = |links: usize| {
        let link = |n| format!("<a href='/rowan-castle/{n}/visit'>Visit Rowan Castle {n}</a> ");
        nested(&(0..links).map(link).collect::<String>(), 1)
    };
    let mut files = hostile();
    for (name, body) in [
        ("tables", nested("<table><tr><td>", 1_000)),
        ("lists", nested("<ul><li>", 1_000)),
        ("divs", nested("<div>", 2_000)),
        ("few-links", index(2_000)),
        ("links", index(16_000)),
        ("calm", nested("", 0)),
    ] {
        files.push((name, "text/html", body));
    }
    let names: Vec<_> = files.iter().map(|(name, kind, _)| (*name, *kind)).collect();
    let site = TestServer::start(move |request| {
        let name = request.path.trim_start_matches('/');
        let file = files.iter().find(|(file, ..)| *file == name);
        file.map_or(HttpResponse::new(404, Vec::new()), |(_, kind, body)| {
            HttpResponse::new(200, body.clone()).header("Content-Type", *kind)
        })
    });
    let addresses: Vec<_> = names
        .iter()
        .map(|(name, _)| site.url(&format!("/{name}")))
        .collect();
    let registry = TestServer::start(move |request| {
        let mut entities = serde_json::Map::new();
        for (n, address) in addresses.iter().enumerate() {
            let claim = |value: Value| json!([{"mainsnak": {"datavalue": {"value": value}}}]);
            let item = json!({"labels": {"en": {"value": "Rowan Castle"}}, "claims": {
                "P625": claim(json!({"latitude": n, "longitude": 1})), "P856": claim(json!(address))}});
            entities.insert(format!("Q{}", n + 100), item);
        }
        let empty = json!({"results": {"bindings": []}, "entities": entities});
        assert!(!request.path.is_empty());
        HttpResponse::new(200, empty.to_string())
    });
    let tmp = TempDir::new("hostile-places");
    let read = |wanted: &dyn Fn(&str) -> bool| {
        let mut cmd = pirgano(tmp.path());
        let config = format!(
            "[fetch]\nallow_private_ips=true\nper_domain_rps=1000\n[places_batch]\noverpass_url=\"\"\n\
             wikidata_url=\"{0}\"\nwikidata_query_url=\"{0}\"\n",
            registry.url("/")
        );
        std::fs::write(tmp.path().join("config.toml"), config).unwrap();
        cmd.args(["places-batch", "--sources"]);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for (n, (name, _)) in names
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| wanted(name))
        {
            let place = json!({"id": name, "name": "Rowan Castle", "locality": "Lakeside", "lat": n, "lon": 1,
                               "wikidata": format!("Q{}", n + 100)});
            writeln!(input, "{place}").unwrap();
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", output.status);
        let rows = String::from_utf8(output.stdout).unwrap();
        let rows = rows.lines().map(|l| serde_json::from_str(l).unwrap());
        rows.collect::<Vec<Value>>()
    };
    let mut rows = read(&|name| !name.contains("links"));
    // An index with eight times the links took the square of that. On any machine. Each goes in its
    // own batch, as the time of a place includes the wait for the others.
    let mut time = |id: &str| {
        let row = read(&|name| name == id).remove(0);
        let ms = row["elapsed_ms"].as_u64().unwrap().max(1);
        rows.push(row);
        ms
    };
    let (few, many) = (time("few-links"), time("links"));
    assert!(many < 20 * few, "{few} ms and {many} ms");
    assert_eq!(rows.len(), names.len());
    for row in rows {
        let id = row["id"].as_str().unwrap();
        match id {
            "tables" | "lists" | "divs" | "few-links" | "links" | "calm" => {
                assert_eq!(row["status"], "site", "{id}: {:?}", row["failures"]);
                let content = row["pages"][0]["content"].as_str().unwrap();
                assert!(content.contains("ordinary words"), "{id}");
            }
            _ => assert!(row["identity"].is_object(), "{id}: {row}"),
        }
    }
}
