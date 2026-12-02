use hickory_resolver::TokioResolver;
use krill_core::{KrillError, Result};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use url::Url;

#[derive(Clone)]
pub struct SsrfGuard {
    resolver: TokioResolver,
    allow_private: bool,
}

#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub host: String,
    pub port: u16,
    pub pinned_addr: SocketAddr,
}

impl SsrfGuard {
    pub fn new(allow_private: bool) -> Result<Self> {
        let resolver = TokioResolver::builder_tokio()
            .map_err(|e| KrillError::Http(format!("dns resolver init failed: {e}")))?
            .build()
            .map_err(|e| KrillError::Http(format!("dns resolver build failed: {e}")))?;
        Ok(Self {
            resolver,
            allow_private,
        })
    }

    /// Validate URL scheme, hostname, resolve DNS, ensure ALL resolved IPs are public,
    /// and return a pinned SocketAddr to defeat DNS rebinding.
    pub async fn validate_and_resolve(&self, url: &Url) -> Result<ResolvedTarget> {
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return Err(KrillError::SsrfBlocked(format!(
                "scheme '{scheme}' not allowed"
            )));
        }

        let host = url
            .host_str()
            .ok_or_else(|| KrillError::InvalidUrl("missing host".to_string()))?
            .trim_end_matches('.')
            .to_ascii_lowercase();

        let port = url
            .port_or_known_default()
            .ok_or_else(|| KrillError::InvalidUrl("missing port".to_string()))?;

        if !self.allow_private && is_blocked_hostname(&host) {
            return Err(KrillError::SsrfBlocked(format!("blocked host '{host}'")));
        }

        // Literal IP address
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
            if !self.allow_private && is_non_public_ip(ip) {
                return Err(KrillError::SsrfBlocked(format!("non-public IP {ip}")));
            }
            return Ok(ResolvedTarget {
                host,
                port,
                pinned_addr: SocketAddr::new(ip, port),
            });
        }

        let lookup = self
            .resolver
            .lookup_ip(host.as_str())
            .await
            .map_err(|e| KrillError::Http(format!("dns lookup failed for '{host}': {e}")))?;

        let ips: Vec<IpAddr> = lookup.iter().collect();
        if ips.is_empty() {
            return Err(KrillError::Http(format!("no DNS records for '{host}'")));
        }

        for ip in &ips {
            if !self.allow_private && is_non_public_ip(*ip) {
                return Err(KrillError::SsrfBlocked(format!(
                    "host '{host}' resolved to non-public IP {ip}"
                )));
            }
        }

        // Prefer IPv4 if available for broad compatibility, else first IPv6
        let chosen = ips
            .iter()
            .copied()
            .find(IpAddr::is_ipv4)
            .unwrap_or(ips[0]);

        Ok(ResolvedTarget {
            host,
            port,
            pinned_addr: SocketAddr::new(chosen, port),
        })
    }
}

pub fn is_blocked_hostname(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "metadata.google.internal"
        || host == "metadata"
}

pub fn is_non_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_non_public_v4(v4),
        IpAddr::V6(v6) => is_non_public_v6(v6),
    }
}

fn is_non_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 192 && b == 0 && c == 0) // IETF Protocol Assignments
        || (a == 198 && (b == 18 || b == 19)) // Benchmarking 198.18.0.0/15
        || a >= 240 // Reserved / Class E
        || a == 0 // "This" network 0.0.0.0/8
}

fn is_non_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_non_public_v4(v4);
    }
    let segs = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00 // Unique local fc00::/7
        || (segs[0] & 0xffc0) == 0xfe80 // Link-local fe80::/10
        || (segs[0] == 0x2001 && segs[1] == 0x0db8) // Documentation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_and_metadata_ips() {
        let blocked = [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
        ];
        for s in blocked {
            let ip: IpAddr = s.parse().unwrap();
            assert!(is_non_public_ip(ip), "expected {s} to be blocked");
        }
    }

    #[test]
    fn allows_public_ips() {
        let allowed = ["1.1.1.1", "8.8.8.8", "93.184.216.34", "2606:2800:220:1::"];
        for s in allowed {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!is_non_public_ip(ip), "expected {s} to be allowed");
        }
    }

    #[test]
    fn blocks_local_hostnames() {
        assert!(is_blocked_hostname("localhost"));
        assert!(is_blocked_hostname("metadata.google.internal"));
        assert!(is_blocked_hostname("printer.local"));
        assert!(!is_blocked_hostname("en.wikipedia.org"));
    }
}
