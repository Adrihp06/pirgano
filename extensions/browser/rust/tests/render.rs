//! Optional end-to-end fixture. The renderer must execute JS and prevent all
//! calls to the second origin, even though both listeners are on loopback.
use pirgano_browser::{
    browser::discover_chromium, policy::parse_allowlist, render::BrowserRenderer,
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

#[test]
#[ignore = "requires local Chromium and Linux user/network namespaces"]
fn renders_allowed_script_without_contacting_foreign_origin() {
    let renderer = BrowserRenderer::new(discover_chromium().unwrap());
    renderer.check_startup().unwrap();
    let fixture = TcpListener::bind("127.0.0.1:0").unwrap();
    let canary = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", fixture.local_addr().unwrap());
    let forbidden = canary.local_addr().unwrap();
    let serve = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut client, _) = fixture.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = [0; 4096];
            let n = client.read(&mut input).unwrap();
            let (kind, body) = if input[..n].starts_with(b"GET /run.js ") {
                (
                    "application/javascript",
                    format!(
                        "document.body.dataset.loaded='ready';fetch('http://{forbidden}/hidden').catch(()=>{{}})"
                    ),
                )
            } else {
                (
                    "text/html",
                    "<body><script src='/run.js'></script></body>".into(),
                )
            };
            write!(client,"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let allowed = parse_allowlist(&origin).unwrap();
    let html = renderer
        .render(&format!("{origin}/"), &allowed, 8.5)
        .unwrap();
    assert!(html.contains("data-loaded=\"ready\""), "{html}");
    serve.join().unwrap();
    canary.set_nonblocking(true).unwrap();
    assert_eq!(
        canary.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
