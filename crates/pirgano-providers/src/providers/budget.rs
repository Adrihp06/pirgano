//! Independent, bounded pacing and cooldowns for keyless HTTP providers.
use chrono::Utc;
use governor::{
    Quota, RateLimiter,
    clock::DefaultClock,
    state::{InMemoryState, NotKeyed},
};
use pirgano_core::{PirganoError, Result};
use pirgano_fetch::fetcher::retry_after_duration;
use reqwest::{RequestBuilder, Response, StatusCode, header::RETRY_AFTER};
use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) struct RequestBudget {
    name: &'static str,
    limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
    resume: Mutex<Option<Instant>>,
}

impl RequestBudget {
    pub fn new(name: &'static str) -> Self {
        let quota = Quota::with_period(Duration::from_millis(600))
            .unwrap()
            .allow_burst(NonZeroU32::new(2).unwrap());
        Self::with_quota(name, quota)
    }

    pub(crate) fn with_quota(name: &'static str, quota: Quota) -> Self {
        Self::with_limiter(name, Arc::new(RateLimiter::direct(quota)))
    }

    pub(crate) fn with_limiter(
        name: &'static str,
        limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
    ) -> Self {
        Self {
            name,
            limiter,
            resume: Mutex::new(None),
        }
    }

    fn error(&self, message: impl Into<String>) -> PirganoError {
        PirganoError::Provider {
            provider: self.name.into(),
            message: message.into(),
        }
    }

    fn check(&self) -> Result<()> {
        if self
            .resume
            .lock()
            .unwrap()
            .is_some_and(|at| at > Instant::now())
        {
            return Err(self.error("paced: cooldown active"));
        }
        Ok(())
    }

    fn pause(&self, status: StatusCode, retry: Option<&str>) -> Result<()> {
        if status.is_success() {
            return Ok(());
        }
        if matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        ) {
            let wait = retry
                .and_then(|v| retry_after_duration(v, Utc::now()))
                .unwrap_or(Duration::from_secs(30))
                .clamp(Duration::from_secs(1), Duration::from_secs(86400));
            let mut resume = self.resume.lock().unwrap();
            *resume = (*resume).max(Some(Instant::now() + wait));
            // A throttled service must not open the breaker for its siblings.
            return Err(self.error(format!("paced: HTTP {status}, cooldown")));
        }
        Err(self.error(format!("HTTP {status}")))
    }

    /// Limit both declared and decoded bytes. Never put the request URL or
    /// upstream error body (which may echo the query) in a provider diagnostic.
    pub async fn body(&self, mut response: Response, max: usize) -> Result<Vec<u8>> {
        if response
            .content_length()
            .is_some_and(|size| size > max as u64)
        {
            return Err(self.error("response exceeds maximum size"));
        }
        let mut bytes = vec![];
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| self.error("invalid response"))?
        {
            self.append(&mut bytes, &chunk, max)?;
        }
        Ok(bytes)
    }

    /// MediaWiki's Action API can send an error envelope with a successful HTTP status.
    pub fn action_json<T: serde::de::DeserializeOwned>(&self, bytes: &[u8]) -> Result<T> {
        let invalid = || self.error("invalid action response");
        let body: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        if let Some(error) = body
            .get("error")
            .or_else(|| body.get("errors").and_then(|v| v.get(0)))
        {
            if matches!(
                error["code"].as_str(),
                Some("ratelimited" | "maxlag" | "readonly")
            ) {
                self.pause(StatusCode::SERVICE_UNAVAILABLE, None)?;
            }
            if matches!(
                error["code"].as_str(),
                Some("permissiondenied" | "readapidenied" | "blocked" | "autoblocked")
            ) {
                return Err(self.error("action access_restricted"));
            }
            return Err(self.error("action rejected"));
        }
        serde_json::from_value(body).map_err(|_| invalid())
    }

    pub(super) fn append(&self, dst: &mut Vec<u8>, chunk: &[u8], max: usize) -> Result<()> {
        if dst.len().saturating_add(chunk.len()) > max {
            return Err(self.error("response exceeds maximum size"));
        }
        dst.extend_from_slice(chunk);
        Ok(())
    }

    pub async fn send(&self, request: RequestBuilder, wait: bool) -> Result<Response> {
        self.check()?;
        if wait {
            tokio::time::timeout(Duration::from_millis(650), self.limiter.until_ready())
                .await
                .map_err(|_| self.error("paced: no slot"))?;
            self.check()?;
        } else {
            // Sibling editions and optional enrichment never queue ahead of a new search.
            self.limiter
                .check()
                .map_err(|_| self.error("paced: no spare slot"))?;
        }
        let resp = request
            .send()
            .await
            .map_err(|e| self.error(e.without_url().to_string()))?;
        self.pause(
            resp.status(),
            resp.headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
        )?;
        Ok(resp)
    }

    /// For batches, where a late answer is better than none: sleep through a cooldown (up to five
    /// minutes) and insist for about a minute after a refusal or a transport failure.
    pub async fn send_patiently(
        &self,
        request: impl Fn(u32) -> RequestBuilder,
    ) -> Result<Response> {
        let mut attempt = 1;
        loop {
            let resume = *self.resume.lock().unwrap();
            if let Some(wait) = resume.and_then(|at| at.checked_duration_since(Instant::now())) {
                if wait > Duration::from_secs(300) {
                    self.check()?;
                }
                tokio::time::sleep(wait).await;
            }
            self.limiter.until_ready().await;
            let result = match request(attempt).send().await {
                Ok(resp) => {
                    let retry = resp.headers().get(RETRY_AFTER);
                    self.pause(resp.status(), retry.and_then(|v| v.to_str().ok()))
                        .map(|()| resp)
                }
                Err(e) => Err(self.error(e.without_url().to_string())),
            };
            if let Err(e) = &result {
                tracing::warn!("{e} (attempt {attempt})");
            }
            if result.is_ok() || attempt == 5 {
                return result;
            }
            tokio::time::sleep(Duration::from_secs(5 * u64::from(attempt))).await;
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn action_errors_are_not_empty_successes() {
        let api = RequestBudget::new("wikipedia");
        let parse = |s: &str| api.action_json::<serde_json::Value>(s.as_bytes());
        assert!(parse(r#"{"batchcomplete":true}"#).is_ok());
        let err = parse(r#"{"error":{"code":"badvalue","info":"PRIVATE"}}"#).unwrap_err();
        assert!(!err.to_string().contains("PRIVATE"));
        assert!(api.check().is_ok());
        assert!(parse(r#"{"errors":[{"code":"maxlag"}]}"#).is_err());
        assert!(api.check().is_err());
    }
    #[test]
    fn backoff_is_monotone_and_service_local() {
        let api = RequestBudget::new("wikipedia");
        assert!(
            api.pause(StatusCode::TOO_MANY_REQUESTS, Some("90"))
                .unwrap_err()
                .to_string()
                .contains("paced:")
        );
        let first = *api.resume.lock().unwrap();
        assert!(first.unwrap() > Instant::now() + Duration::from_secs(80));
        assert!(
            api.pause(StatusCode::SERVICE_UNAVAILABLE, Some("2"))
                .is_err()
        );
        api.pause(StatusCode::OK, None).unwrap();
        assert_eq!(*api.resume.lock().unwrap(), first);
        assert!(api.check().is_err());
        assert!(RequestBudget::new("wikidata").check().is_ok());
    }
    #[tokio::test]
    async fn cooldown_and_exhaustion_skip_before_transport() {
        let api = RequestBudget::new("wikipedia");
        let req = || reqwest::Client::new().get("invalid url");
        for _ in 0..2 {
            api.limiter.check().unwrap();
        }
        assert!(
            api.send(req(), false)
                .await
                .unwrap_err()
                .to_string()
                .contains("no spare")
        );
        assert!(api.pause(StatusCode::TOO_MANY_REQUESTS, None).is_err());
        assert!(
            api.send(req(), true)
                .await
                .unwrap_err()
                .to_string()
                .contains("cooldown")
        );
    }
}
