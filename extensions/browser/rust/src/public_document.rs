//! Network broker policy for the opt-in public-document renderer. Chromium has no network.
use crate::http_client::{Budget, FetchedResource, fetch_public};
use crate::policy::{Blocked, Origin, is_public, parse_target_url, pinned_address};
use crate::robots::RobotsRules;
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(crate) struct PublicResources {
    checked: HashMap<Origin, (IpAddr, RobotsRules)>,
    visited: HashSet<String>,
    denied: HashSet<Origin>,
}

impl PublicResources {
    pub(crate) fn new() -> Self {
        Self {
            checked: HashMap::new(),
            visited: HashSet::new(),
            denied: HashSet::new(),
        }
    }

    pub(crate) fn fetch(
        &mut self,
        url: &str,
        headers: &[(String, String)],
        allowed: &HashSet<Origin>,
        deadline: Instant,
        budget: &Budget,
        navigation: bool,
    ) -> Result<FetchedResource, Blocked> {
        let (origin, mut parsed) = parse_target_url(url)?;
        if !allowed.contains(&origin)
            || !matches!(origin.port, 80 | 443)
            || self.denied.contains(&origin)
        {
            return Err(Blocked("public document policy denied origin"));
        }
        parsed.set_fragment(None);
        if !self.visited.insert(parsed.to_string()) {
            return Err(Blocked("duplicate resource request"));
        }
        if !self.checked.contains_key(&origin) {
            // Negative checks are sticky for this render; there is no retry path.
            self.denied.insert(origin.clone());
            let ip = resolve_public(&origin, deadline)?;
            let robot_url = parsed
                .join("/robots.txt")
                .map_err(|_| Blocked("invalid robots target"))?;
            let _pace = pace(&origin, deadline)?;
            let response = fetch_public(
                origin.clone(),
                robot_url,
                &[("Accept".into(), "text/plain".into())],
                ip,
                deadline,
                budget,
            );
            let rules = match response {
                Ok(resource)
                    if resource.status == 200
                        && resource.body.len() <= 512 * 1024
                        && !resource
                            .header("content-type")
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains("html") =>
                {
                    let text = std::str::from_utf8(&resource.body)
                        .map_err(|_| Blocked("robots unavailable"))?;
                    if text
                        .trim_start_matches('\u{feff}')
                        .trim_start()
                        .starts_with('<')
                    {
                        return Err(Blocked("robots unavailable"));
                    }
                    RobotsRules::parse(text.trim_start_matches('\u{feff}'), "pirgano")
                }
                Ok(resource) if matches!(resource.status, 404 | 410) => RobotsRules::default(),
                Ok(resource) => {
                    if matches!(resource.status, 401 | 402 | 403 | 429 | 451 | 503) {
                        stop_origin(&origin);
                    }
                    self.denied.insert(origin);
                    return Err(Blocked("robots unavailable"));
                }
                Err(error) => {
                    self.denied.insert(origin);
                    return Err(error);
                }
            };
            self.checked.insert(origin.clone(), (ip, rules));
            self.denied.remove(&origin);
        }
        let (ip, rules) = self
            .checked
            .get(&origin)
            .ok_or(Blocked("robots unavailable"))?;
        if !rules.is_allowed(&crate::policy::request_target(&parsed)) {
            return Err(Blocked("robots denied resource"));
        }
        let _pace = pace(&origin, deadline)?;
        let response = fetch_public(origin.clone(), parsed, headers, *ip, deadline, budget)?;
        if matches!(response.status, 401 | 402 | 403 | 429 | 451 | 503) {
            stop_origin(&origin);
            self.denied.insert(origin);
            return Err(Blocked("publisher access restriction"));
        }
        if response.status != 200 {
            return Err(Blocked("non-200 resource"));
        }
        if navigation && !public_html(&response.body) {
            stop_origin(&origin);
            self.denied.insert(origin);
            return Err(Blocked("document access restriction"));
        }
        Ok(response)
    }
}

fn public_html(bytes: &[u8]) -> bool {
    let html = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if [
        "cf-browser-verification",
        "cf-chl-",
        "captcha-delivery.com/",
        "challenges.cloudflare.com/",
        "hcaptcha.com/",
        "g-recaptcha",
        "subscribe to continue reading",
        "sign in to continue reading",
        "<title>just a moment",
        "<title>access denied",
        "<title>request blocked",
        "<title>captcha",
        "verify you are human",
    ]
    .iter()
    .any(|marker| html.contains(marker))
    {
        return false;
    }
    !html
        .match_indices("\"isaccessibleforfree\"")
        .any(|(i, key)| {
            html[i + key.len()..]
                .trim_start()
                .strip_prefix(':')
                .is_some_and(|s| {
                    let s = s.trim_start();
                    s.starts_with("false") || s.starts_with("\"false\"")
                })
        })
}

fn resolve_public(origin: &Origin, deadline: Instant) -> Result<IpAddr, Blocked> {
    static LOOKUPS: AtomicUsize = AtomicUsize::new(0);
    // The system resolver is blocking. Bound both wait time and outstanding resolver jobs.
    loop {
        let current = LOOKUPS.load(Ordering::Acquire);
        if current >= 2 {
            return Err(Blocked("DNS resolver busy"));
        }
        if LOOKUPS
            .compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break;
        }
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let host = origin.host.clone();
    let port = origin.port;
    if std::thread::Builder::new()
        .spawn(move || {
            let answer = pinned_address(&host, port).and_then(|ip| {
                if is_public(ip) {
                    Ok(ip)
                } else {
                    Err(Blocked("non-public address"))
                }
            });
            let _ = tx.send(answer);
            LOOKUPS.fetch_sub(1, Ordering::AcqRel);
        })
        .is_err()
    {
        LOOKUPS.fetch_sub(1, Ordering::AcqRel);
        return Err(Blocked("DNS resolver unavailable"));
    }
    rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(2)),
    )
    .map_err(|_| Blocked("DNS deadline"))?
}

#[derive(Clone, Copy)]
enum OriginState {
    Next(Instant),
    InFlight(Instant),
    Blocked,
}
struct OriginPermit((String, u16));
impl Drop for OriginPermit {
    fn drop(&mut self) {
        if let Ok(mut origins) = origin_states().lock()
            && let Some(state @ OriginState::InFlight(_)) = origins.get_mut(&self.0)
            && let OriginState::InFlight(next) = *state
        {
            *state = OriginState::Next(next);
        }
    }
}
fn origin_states() -> &'static Mutex<HashMap<(String, u16), OriginState>> {
    static ORIGINS: OnceLock<Mutex<HashMap<(String, u16), OriginState>>> = OnceLock::new();
    ORIGINS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn pace(origin: &Origin, deadline: Instant) -> Result<OriginPermit, Blocked> {
    let key = (origin.host.clone(), origin.port);
    loop {
        let now = Instant::now();
        let next = {
            let mut origins = origin_states()
                .lock()
                .map_err(|_| Blocked("pacer unavailable"))?;
            match origins.get(&key) {
                Some(OriginState::Blocked) => return Err(Blocked("publisher access restriction")),
                Some(OriginState::Next(next)) if *next > now => *next,
                Some(OriginState::InFlight(_)) => now + Duration::from_millis(25),
                _ => {
                    if !origins.contains_key(&key) && origins.len() >= 128 {
                        return Err(Blocked("too many publisher origins"));
                    }
                    origins.insert(
                        key.clone(),
                        OriginState::InFlight(now + Duration::from_secs(1)),
                    );
                    return Ok(OriginPermit(key));
                }
            }
        };
        if next >= deadline {
            return Err(Blocked("publisher pacing deadline"));
        }
        std::thread::sleep(next - now);
    }
}
fn stop_origin(origin: &Origin) {
    if let Ok(mut origins) = origin_states().lock() {
        origins.insert((origin.host.clone(), origin.port), OriginState::Blocked);
    }
}

/// The strict endpoint is unavailable unless the service itself is supervised by a
/// Debian cgroup-v2 slice with explicit RSS, task and CPU quotas. Children inherit it.
pub(crate) fn supervised() -> bool {
    let Ok(data) = std::fs::read_to_string("/proc/self/cgroup") else {
        return false;
    };
    let Some(path) = data.lines().find_map(|line| line.strip_prefix("0::/")) else {
        return false;
    };
    let relative = std::path::Path::new(path);
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    let group = std::path::Path::new("/sys/fs/cgroup").join(relative);
    let read = |file: &str| std::fs::read_to_string(group.join(file)).ok();
    let number = |file: &str| read(file).and_then(|s| s.trim().parse::<u64>().ok());
    let memory = number("memory.max").is_some_and(|n| n <= 1_610_612_736);
    let tasks = number("pids.max").is_some_and(|n| n <= 256);
    let cpu = read("cpu.max").is_some_and(|s| {
        let limits = s.split_whitespace().map(str::parse::<u64>).collect::<Result<Vec<_>, _>>();
        matches!(limits.as_deref(), Ok([quota, period]) if *period > 0 && *quota <= period.saturating_mul(2))
    });
    memory && tasks && cpu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_html_is_not_executed() {
        assert!(!public_html(
            b"<title>Just a moment...</title><script>doNotExecute()</script>"
        ));
        assert!(!public_html(
            b"<script>{\"isAccessibleForFree\": false}</script>"
        ));
        assert!(public_html(
            b"<html><title>Local museum</title><script>app()</script></html>"
        ));
    }

    #[test]
    fn pins_require_public_address() {
        let origin = Origin {
            scheme: "http".into(),
            host: "127.0.0.1".into(),
            port: 80,
        };
        assert!(resolve_public(&origin, Instant::now() + Duration::from_secs(1)).is_err());
    }
}
