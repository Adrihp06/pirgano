//! Transport for the scraped engines (DuckDuckGo, Bing, Seznam, RightDAO).
//!
//! The engines check that a client looks like the browser it claims to be. Sending Chrome's
//! User-Agent over `reqwest` + `rustls` fails that check on the TLS handshake and HTTP/2 settings,
//! so with the `impersonate` feature these requests go through `wreq` with a Chrome profile: the
//! handshake, HTTP/2 frames and default headers all match a real Chrome. The engine modules still
//! build their requests with `reqwest`; only the method, URL, body and a few request-specific
//! headers are carried over, and the profile supplies the browser headers.
//!
//! Mwmbl is an open API and keeps the plain client with Pirgano's own User-Agent.

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Sets whether scraped engines use the browser fingerprint (`[providers.web_engines]
/// impersonate`). Ignored without the `impersonate` feature.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// True when requests to scraped engines go through the browser-grade client.
pub fn active() -> bool {
    cfg!(feature = "impersonate") && ENABLED.load(Ordering::Relaxed)
}

#[cfg(feature = "impersonate")]
mod imp {
    use std::sync::OnceLock;
    use std::time::Duration;

    /// Request headers that belong to the request itself rather than to the browser; the Chrome
    /// profile sets User-Agent, Accept, Sec-* and Accept-Encoding.
    const CARRIED: &[&str] = &["content-type", "origin", "referer", "accept-language"];

    fn client() -> Result<&'static wreq::Client, String> {
        static CLIENT: OnceLock<Result<wreq::Client, String>> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                let emulation = wreq_util::Emulation::builder()
                    .profile(wreq_util::Profile::Chrome149)
                    .build();
                wreq::Client::builder()
                    .emulation(emulation)
                    .connect_timeout(Duration::from_secs(5))
                    .timeout(Duration::from_secs(12))
                    .build()
                    .map_err(|e| format!("browser client: {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(super) async fn send(req: reqwest::Request) -> Result<(u16, String), String> {
        let client = client()?;
        let method = match req.method().as_str() {
            "POST" => wreq::Method::POST,
            _ => wreq::Method::GET,
        };
        let mut rb = client.request(method, req.url().as_str());
        for (name, value) in req.headers() {
            if CARRIED.contains(&name.as_str())
                && let Ok(v) = value.to_str()
            {
                rb = rb.header(name.as_str(), v);
            }
        }
        if let Some(bytes) = req.body().and_then(|b| b.as_bytes()) {
            rb = rb.body(bytes.to_vec());
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp
            .text()
            .await
            .map_err(|e| format!("read body failed: {e}"))?;
        Ok((status, body))
    }
}

/// Sends a built request through the browser-grade client.
#[cfg(feature = "impersonate")]
pub(crate) async fn send(req: reqwest::Request) -> Result<(u16, String), String> {
    imp::send(req).await
}

#[cfg(not(feature = "impersonate"))]
pub(crate) async fn send(_req: reqwest::Request) -> Result<(u16, String), String> {
    Err("built without the `impersonate` feature".into())
}
