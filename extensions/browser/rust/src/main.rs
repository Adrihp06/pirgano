use pirgano_browser::browser::discover_chromium;
use pirgano_browser::policy::{parse_allowlist, validate_token};
use pirgano_browser::render::BrowserRenderer;
use pirgano_browser::server::{Server, ServerConfig};
use std::process::ExitCode;
use std::sync::Arc;

fn run() -> Result<(), String> {
    let origins =
        parse_allowlist(&std::env::var("PIRGANO_BROWSER_ALLOW_ORIGINS").unwrap_or_default())?;
    let token = std::env::var("PIRGANO_BROWSER_TOKEN").unwrap_or_default();
    validate_token(&token)?;
    let port_text = std::env::var("PIRGANO_BROWSER_PORT").unwrap_or_else(|_| "8765".to_string());
    let port = port_text
        .trim()
        .parse::<u16>()
        .map_err(|e| format!("invalid PIRGANO_BROWSER_PORT: {e}"))?;
    let chromium = discover_chromium()?;
    let renderer = Arc::new(BrowserRenderer::new(chromium));
    let origin_count = origins.len();
    let server = Server::bind(
        ServerConfig {
            port,
            token,
            origins,
        },
        renderer.clone(),
    )?;
    let addr = server
        .local_addr()
        .map_err(|e| format!("cannot read listen address: {e}"))?;
    renderer.check_startup()?;
    if origin_count == 0 {
        eprintln!(
            "pirgano-browser: PIRGANO_BROWSER_ALLOW_ORIGINS is empty, every render is refused"
        );
    }
    eprintln!(
        "pirgano-browser: 127.0.0.1:{}, {} allowed origin(s)",
        addr.port(),
        origin_count
    );
    server.serve().map_err(|e| format!("server failed: {e}"))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pirgano-browser: cannot start: {error}");
            ExitCode::FAILURE
        }
    }
}
