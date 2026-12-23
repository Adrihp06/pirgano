use crate::browser::{BrowserProcess, CdpError};
use crate::http_client::{Budget, fetch};
pub use crate::policy::MAX_HTML_BYTES;
use crate::policy::{
    Blocked, DOCUMENT_CSP, MAX_RENDER_SECS, MAX_REQUESTS, Origin, USER_AGENT, origin_of,
};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    Timeout,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererError {
    Timeout,
    Failed,
}

impl std::fmt::Display for RendererError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RendererError::Timeout => f.write_str("TimeoutError"),
            RendererError::Failed => f.write_str("RenderError"),
        }
    }
}

pub struct BrowserRenderer {
    chromium: PathBuf,
}

impl BrowserRenderer {
    pub fn new(chromium: PathBuf) -> Self {
        Self { chromium }
    }

    pub fn chromium(&self) -> &Path {
        &self.chromium
    }

    pub fn check_startup(&self) -> Result<(), String> {
        crate::browser::check_startup(&self.chromium)
    }

    pub fn render(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
    ) -> Result<String, RendererError> {
        self.render_policy(url, origins, seconds, false)
    }

    pub fn render_public(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
    ) -> Result<String, RendererError> {
        if !crate::public_document::supervised() {
            return Err(RendererError::Failed);
        }
        self.render_policy(url, origins, seconds, true)
    }

    fn render_policy(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
        public: bool,
    ) -> Result<String, RendererError> {
        let deadline =
            Instant::now() + Duration::from_secs_f64(seconds.clamp(1.0, MAX_RENDER_SECS));
        let fetch_deadline = deadline - Duration::from_secs_f64((1.5f64).min(seconds / 3.0));
        let browser = BrowserProcess::launch(&self.chromium).map_err(|_| RendererError::Failed)?;
        let mut session = RenderSession {
            browser,
            origins,
            deadline,
            fetch_deadline,
            budget: Budget::new(crate::http_client::MAX_TOTAL_BYTES),
            requests: 0,
            navigated: false,
            main_frame_id: String::new(),
            page_session: String::new(),
            target_id: String::new(),
            browser_context_id: String::new(),
            quiet_since: Instant::now(),
            committed: false,
            current_url: None,
            public: public.then(crate::public_document::PublicResources::new),
        };
        match session.render(url) {
            Ok(html) => Ok(html),
            Err(RenderError::Timeout) => Err(RendererError::Timeout),
            Err(RenderError::Failed) => Err(RendererError::Failed),
        }
    }
}

struct RenderSession<'a> {
    browser: BrowserProcess,
    origins: &'a HashSet<Origin>,
    deadline: Instant,
    fetch_deadline: Instant,
    budget: Budget,
    requests: usize,
    navigated: bool,
    main_frame_id: String,
    page_session: String,
    target_id: String,
    browser_context_id: String,
    quiet_since: Instant,
    committed: bool,
    current_url: Option<String>,
    public: Option<crate::public_document::PublicResources>,
}

fn map_cdp_error(error: CdpError) -> RenderError {
    match error {
        CdpError::Timeout => RenderError::Timeout,
        _ => RenderError::Failed,
    }
}

fn map_cdp_recv_error(error: CdpError) -> RenderError {
    match error {
        CdpError::Timeout => RenderError::Timeout,
        _ => RenderError::Failed,
    }
}

impl<'a> RenderSession<'a> {
    fn command(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        deadline: Instant,
    ) -> Result<Value, RenderError> {
        let session_owned = session.map(str::to_owned);
        let id = self
            .browser
            .cdp
            .send(method, params, session_owned.as_deref())
            .map_err(map_cdp_error)?;
        loop {
            let message = self
                .browser
                .cdp
                .recv(deadline)
                .map_err(map_cdp_recv_error)?;
            if let Some(message_id) = message.get("id").and_then(Value::as_u64) {
                if message_id == id {
                    if message.get("error").is_some() {
                        return Err(RenderError::Failed);
                    }
                    return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                }
                continue;
            }
            self.dispatch_message(message)?;
        }
    }

    fn dispatch_message(&mut self, message: Value) -> Result<(), RenderError> {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Ok(());
        };
        let method = method.to_string();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let session = message
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.handle_event(&method, &params, session.as_deref())
    }

    fn handle_event(
        &mut self,
        method: &str,
        params: &Value,
        session: Option<&str>,
    ) -> Result<(), RenderError> {
        match method {
            "Fetch.requestPaused" => self.handle_fetch(params, session),
            "Page.frameNavigated" => {
                if let Some(frame) = params.get("frame") {
                    let id = frame.get("id").and_then(Value::as_str);
                    let url = frame.get("url").and_then(Value::as_str);
                    if id == Some(self.main_frame_id.as_str())
                        && let Some(url) = url
                        && url != "about:blank"
                    {
                        self.committed = true;
                        self.current_url = Some(url.to_string());
                        self.quiet_since = Instant::now();
                    }
                }
                Ok(())
            }
            "Page.javascriptDialogOpening" => {
                let _ = self.browser.cdp.send_now(
                    "Page.handleJavaScriptDialog",
                    json!({"accept": false}),
                    session.or(Some(self.page_session.as_str())),
                );
                Ok(())
            }
            "Target.attachedToTarget" => {
                // attachToTarget emits its own event before replying with the
                // session ID. Keep that target and close only additional ones.
                if let Some(id) = params
                    .pointer("/targetInfo/targetId")
                    .and_then(Value::as_str)
                    && id != self.target_id
                {
                    self.browser
                        .cdp
                        .send_now("Target.closeTarget", json!({"targetId":id}), None)
                        .map_err(map_cdp_error)?;
                }
                Ok(())
            }
            "Inspector.targetCrashed" | "Target.targetCrashed" => Err(RenderError::Failed),
            _ => Ok(()),
        }
    }

    fn send_fulfill(
        &mut self,
        request_id: &str,
        session: Option<&str>,
        status: u16,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<(), RenderError> {
        let response_headers: Vec<Value> = headers
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        self.browser
            .cdp
            .send_now(
                "Fetch.fulfillRequest",
                json!({
                    "requestId": request_id,
                    "responseCode": status,
                    "responseHeaders": response_headers,
                    "body": base64::engine::general_purpose::STANDARD.encode(body),
                }),
                session.or(Some(self.page_session.as_str())),
            )
            .map_err(map_cdp_error)
    }

    fn send_fail(
        &mut self,
        request_id: &str,
        session: Option<&str>,
        navigation: bool,
    ) -> Result<(), RenderError> {
        self.browser
            .cdp
            .send_now(
                "Fetch.failRequest",
                json!({
                    "requestId": request_id,
                    "errorReason": if navigation { "Aborted" } else { "BlockedByClient" },
                }),
                session.or(Some(self.page_session.as_str())),
            )
            .map_err(map_cdp_error)
    }

    fn handle_fetch(&mut self, params: &Value, session: Option<&str>) -> Result<(), RenderError> {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return Ok(());
        };
        let request_id = request_id.to_string();
        let request = params.get("request").cloned().unwrap_or(Value::Null);
        let url = request
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let resource_type = params
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let frame_id = params.get("frameId").and_then(Value::as_str);
        let navigation = resource_type.eq_ignore_ascii_case("Document");
        let in_page_session = session == Some(self.page_session.as_str());

        if !in_page_session {
            self.requests += 1;
            self.send_fail(&request_id, session, navigation)?;
            self.quiet_since = Instant::now();
            return Ok(());
        }

        self.requests += 1;
        if self.requests > MAX_REQUESTS || method != "GET" {
            self.send_fail(&request_id, session, navigation)?;
            self.quiet_since = Instant::now();
            return Ok(());
        }
        if navigation {
            if self.navigated || frame_id != Some(self.main_frame_id.as_str()) {
                self.send_fail(&request_id, session, true)?;
                self.quiet_since = Instant::now();
                return Ok(());
            }
            self.navigated = true;
        } else if resource_type.eq_ignore_ascii_case("Stylesheet") {
            self.send_fulfill(
                &request_id,
                session,
                200,
                &[("content-type".to_string(), "text/css".to_string())],
                b"",
            )?;
            self.quiet_since = Instant::now();
            return Ok(());
        } else if !(resource_type.eq_ignore_ascii_case("Script")
            || resource_type.eq_ignore_ascii_case("XHR")
            || resource_type.eq_ignore_ascii_case("Fetch"))
        {
            self.send_fail(&request_id, session, false)?;
            self.quiet_since = Instant::now();
            return Ok(());
        }

        let request_headers = request_headers(&request);
        let result = match &mut self.public {
            Some(policy) => policy.fetch(
                &url,
                &request_headers,
                self.origins,
                self.fetch_deadline,
                &self.budget,
                navigation,
            ),
            None => fetch(
                &url,
                &request_headers,
                self.origins,
                self.fetch_deadline,
                &self.budget,
            ),
        };
        match result {
            Ok(resource) => {
                if navigation {
                    let is_html = resource
                        .header("content-type")
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains("html");
                    if resource.status != 200 || !is_html {
                        self.send_fail(&request_id, session, true)?;
                        self.quiet_since = Instant::now();
                        return Ok(());
                    }
                }
                let mut headers: Vec<(String, String)> = resource.headers.clone();
                if navigation {
                    let existing = resource
                        .header("content-security-policy")
                        .unwrap_or("")
                        .to_string();
                    let policy = if existing.is_empty() {
                        DOCUMENT_CSP.to_string()
                    } else {
                        format!("{}, {}", DOCUMENT_CSP, existing)
                    };
                    headers
                        .retain(|(name, _)| !name.eq_ignore_ascii_case("content-security-policy"));
                    headers.push(("content-security-policy".to_string(), policy));
                }
                self.send_fulfill(
                    &request_id,
                    session,
                    resource.status,
                    &headers,
                    &resource.body,
                )?;
            }
            Err(_blocked) => {
                self.send_fail(&request_id, session, navigation)?;
            }
        }
        self.quiet_since = Instant::now();
        Ok(())
    }

    fn wait_for_commit(&mut self) -> Result<(), RenderError> {
        while !self.committed {
            let message = self
                .browser
                .cdp
                .recv(self.deadline)
                .map_err(map_cdp_recv_error)?;
            self.dispatch_message(message)?;
        }
        Ok(())
    }

    fn wait_networkidle(&mut self) -> Result<(), RenderError> {
        let quiet = Duration::from_millis(500);
        loop {
            let now = Instant::now();
            if now >= self.fetch_deadline {
                break;
            }
            let quiet_at = self.quiet_since + quiet;
            if now >= quiet_at {
                break;
            }
            let wake = quiet_at.min(self.fetch_deadline);
            let wait = wake.saturating_duration_since(now);
            match self.browser.cdp.pump(wait) {
                Some(Ok(message)) => self.dispatch_message(message)?,
                Some(Err(error)) => return Err(map_cdp_recv_error(error)),
                None => {}
            }
        }
        Ok(())
    }

    fn current_frame_url(&mut self) -> Result<String, RenderError> {
        let page_session = self.page_session.clone();
        let tree = self.command(
            "Page.getFrameTree",
            json!({}),
            Some(&page_session),
            self.deadline,
        )?;
        let frame = tree
            .get("frameTree")
            .and_then(|tree| tree.get("frame"))
            .ok_or(RenderError::Failed)?;
        let url = frame
            .get("url")
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?;
        let fragment = frame
            .get("urlFragment")
            .and_then(Value::as_str)
            .unwrap_or("");
        Ok(format!("{url}{fragment}"))
    }

    fn render(&mut self, url: &str) -> Result<String, RenderError> {
        let context = self.command(
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
            None,
            self.deadline,
        )?;
        let browser_context_id = context
            .get("browserContextId")
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?
            .to_string();
        self.browser_context_id = browser_context_id.clone();
        let profile_dir = self.browser.profile_dir().to_string_lossy().to_string();
        let _ = self.browser.cdp.send_now(
            "Browser.setDownloadBehavior",
            json!({
                "behavior": "deny",
                "browserContextId": browser_context_id,
                "downloadPath": profile_dir,
                "eventsEnabled": true,
            }),
            None,
        );
        let target = self.command(
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": browser_context_id}),
            None,
            self.deadline,
        )?;
        let target_id = target
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?
            .to_string();
        self.target_id = target_id.clone();
        let attached = self.command(
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
            self.deadline,
        )?;
        let page_session = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?
            .to_string();
        self.page_session = page_session.clone();
        let page_session = self.page_session.clone();

        self.command("Page.enable", json!({}), Some(&page_session), self.deadline)?;
        self.command(
            "Runtime.enable",
            json!({}),
            Some(&page_session),
            self.deadline,
        )?;
        let tree = self.command(
            "Page.getFrameTree",
            json!({}),
            Some(&page_session),
            self.deadline,
        )?;
        let main_frame_id = tree
            .get("frameTree")
            .and_then(|tree| tree.get("frame"))
            .and_then(|frame| frame.get("id"))
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?
            .to_string();
        self.main_frame_id = main_frame_id;
        self.command(
            "Emulation.setUserAgentOverride",
            json!({"userAgent": USER_AGENT}),
            Some(&page_session),
            self.deadline,
        )?;
        let _ = self
            .browser
            .cdp
            .send_now("Network.enable", json!({}), Some(&page_session));
        let _ = self.browser.cdp.send_now(
            "Network.setCacheDisabled",
            json!({"cacheDisabled": true}),
            Some(&page_session),
        );
        let _ = self.browser.cdp.send_now(
            "Network.setBypassServiceWorker",
            json!({"bypass": true}),
            Some(&page_session),
        );
        self.command(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
            Some(&page_session),
            self.deadline,
        )?;
        let _ = self.browser.cdp.send_now(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            Some(&page_session),
        );

        let page_session = self.page_session.clone();
        let navigate = self.command(
            "Page.navigate",
            json!({"url": url, "referrerPolicy": "unsafeUrl"}),
            Some(&page_session),
            self.deadline,
        )?;
        if navigate
            .get("errorText")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.is_empty())
            || navigate.get("isDownload").and_then(Value::as_bool) == Some(true)
        {
            return Err(RenderError::Failed);
        }
        if !self.committed {
            self.wait_for_commit()?;
        }

        self.wait_networkidle()?;

        let current_url = self.current_frame_url()?;
        let current_origin = origin_of(&current_url).map_err(|_: Blocked| RenderError::Failed)?;
        let requested_origin = origin_of(url).map_err(|_: Blocked| RenderError::Failed)?;
        if current_origin != requested_origin {
            return Err(RenderError::Failed);
        }

        let frame_id = self.main_frame_id.clone();
        let world = self.command(
            "Page.createIsolatedWorld",
            json!({"frameId": frame_id, "worldName": "__pirgano_utility"}),
            Some(&page_session),
            self.deadline,
        )?;
        let context_id = world
            .get("executionContextId")
            .and_then(Value::as_u64)
            .ok_or(RenderError::Failed)?;
        let content_expression = "(function(){let retVal='';if(document.doctype)retVal=new XMLSerializer().serializeToString(document.doctype);if(document.documentElement)retVal+=document.documentElement.outerHTML;return retVal;})()";
        let evaluated = self.command(
            "Runtime.evaluate",
            json!({
                "expression": content_expression,
                "contextId": context_id,
                "returnByValue": true,
                "awaitPromise": false,
            }),
            Some(&page_session),
            self.deadline,
        )?;
        if evaluated.get("exceptionDetails").is_some() {
            return Err(RenderError::Failed);
        }
        let html = evaluated
            .get("result")
            .and_then(|result| result.get("value"))
            .and_then(Value::as_str)
            .ok_or(RenderError::Failed)?
            .to_string();
        if html.len() > MAX_HTML_BYTES {
            return Err(RenderError::Failed);
        }
        self.browser.close_gracefully();
        Ok(html)
    }
}

fn request_headers(request: &Value) -> Vec<(String, String)> {
    let Some(headers) = request.get("headers") else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    if let Some(map) = headers.as_object() {
        for (name, value) in map {
            if let Some(value) = value.as_str() {
                pairs.push((name.clone(), value.to_string()));
            }
        }
    } else if let Some(array) = headers.as_array() {
        for entry in array {
            if let (Some(name), Some(value)) = (
                entry.get("name").and_then(Value::as_str),
                entry.get("value").and_then(Value::as_str),
            ) {
                pairs.push((name.to_string(), value.to_string()));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_headers_accepts_object_and_array() {
        let object = json!({"headers": {"Accept": "text/html", "Cookie": "x"}});
        let pairs = request_headers(&object);
        assert!(pairs.iter().any(|(n, v)| n == "Accept" && v == "text/html"));
        assert!(pairs.iter().any(|(n, v)| n == "Cookie" && v == "x"));
        let array = json!({"headers": [{"name": "Origin", "value": "https://a.test"}]});
        let pairs = request_headers(&array);
        assert_eq!(
            pairs,
            vec![("Origin".to_string(), "https://a.test".to_string())]
        );
    }
}
