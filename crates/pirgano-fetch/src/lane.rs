//! One request at a time per site, for batches that read many sites at once.

use pirgano_core::{PirganoError, Result};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use url::Url;

pub(super) struct Lane {
    sites: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    stopped: Mutex<HashSet<String>>,
    running: Arc<Semaphore>,
}

impl Lane {
    pub fn new(limit: usize) -> Self {
        Self {
            sites: Mutex::default(),
            stopped: Mutex::default(),
            running: Arc::new(Semaphore::new(limit.max(1))),
        }
    }

    /// Wait for the site first, so that a queue for one site never takes the slots of the others.
    pub async fn enter(&self, url: &Url) -> Result<(OwnedMutexGuard<()>, OwnedSemaphorePermit)> {
        let site = site_key(url);
        let turn = {
            let mut sites = self.sites.lock().unwrap_or_else(PoisonError::into_inner);
            sites.entry(site.clone()).or_default().clone()
        };
        let turn = turn.lock_owned().await;
        if self.is_stopped(&site) {
            return Err(PirganoError::Http(super::SITE_STOPPED.into()));
        }
        let slot = self.running.clone().acquire_owned().await;
        Ok((turn, slot.map_err(|e| PirganoError::Http(e.to_string()))?))
    }

    fn is_stopped(&self, site: &str) -> bool {
        let stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        stopped.contains(site)
    }

    pub fn stop(&self, url: &Url) {
        let mut stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        stopped.insert(site_key(url));
    }
}

/// The part of a host that one owner usually runs: `tickets.castle.example` and
/// `www.castle.example` are the same site. IP addresses keep their port.
pub fn site_key(url: &Url) -> String {
    let Some(url::Host::Domain(host)) = url.host() else {
        return url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
    };
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host
        .strip_prefix("www.")
        .unwrap_or(host)
        .split('.')
        .collect();
    // `co.uk`, `or.jp`, `gov.pt`, `gouv.fr`: the owner is one label further.
    let shared = labels.len() > 2
        && labels[labels.len() - 1].len() == 2
        && (labels[labels.len() - 2].len() <= 3 || labels[labels.len() - 2] == "gouv");
    labels[labels.len().saturating_sub(if shared { 3 } else { 2 })..].join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdomains_share_a_site_and_registries_do_not() {
        for (url, site) in [
            ("https://www.castle.example/x", "castle.example"),
            ("https://tickets.castle.example", "castle.example"),
            ("https://www.museum.or.jp/", "museum.or.jp"),
            ("https://www.monument.gov.pt/", "monument.gov.pt"),
            ("https://htg.fr/", "htg.fr"),
            ("http://127.0.0.1:8080/a", "127.0.0.1:8080"),
        ] {
            assert_eq!(site_key(&Url::parse(url).unwrap()), site);
        }
    }

    #[tokio::test]
    async fn a_stopped_site_refuses_and_the_others_go_on() {
        let lane = Lane::new(2);
        let (a, b) = ("https://a.example/", "https://b.example/");
        let (a, b) = (Url::parse(a).unwrap(), Url::parse(b).unwrap());
        let held = lane.enter(&a).await.unwrap();
        let wait = std::time::Duration::from_millis(20);
        assert!(tokio::time::timeout(wait, lane.enter(&a)).await.is_err());
        assert!(lane.enter(&b).await.is_ok());
        lane.stop(&a);
        drop(held);
        assert!(lane.enter(&a).await.is_err());
        assert!(lane.enter(&b).await.is_ok());
    }
}
