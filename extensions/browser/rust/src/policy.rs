pub const USER_AGENT: &str = "pirgano-browser/1";
pub const DOCUMENT_CSP: &str = "sandbox allow-scripts allow-same-origin; worker-src 'none'; frame-src 'none'; object-src 'none'";
pub const MAX_RENDER_SECS: f64 = 8.5;
pub const MAX_RESOURCE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_REQUESTS: usize = 50;
pub const MAX_CONCURRENT: usize = 2;
pub const MAX_BODY_BYTES: usize = 8192;

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin {
    fn default_port(&self) -> u16 {
        if self.scheme == "https" { 443 } else { 80 }
    }

    pub fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == self.default_port() {
            host
        } else {
            format!("{}:{}", host, self.port)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked(pub &'static str);

impl Blocked {
    pub fn reason(&self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Blocked {}

pub fn origin_of(url: &str) -> Result<Origin, Blocked> {
    if !url.is_ascii() || url.bytes().any(|b| b <= b' ' || b == b'\\') {
        return Err(Blocked("bad characters in URL"));
    }
    let scheme_end = url.find(':').ok_or(Blocked("unparseable URL"))?;
    let scheme = url[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(Blocked("only http(s) without credentials"));
    }
    let rest = &url[scheme_end + 1..];
    if !rest.starts_with("//") {
        return Err(Blocked("unparseable URL"));
    }
    let authority_and_more = &rest[2..];
    let authority_end = authority_and_more
        .find(['/', '?', '#'])
        .unwrap_or(authority_and_more.len());
    let authority = &authority_and_more[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(Blocked("only http(s) without credentials"));
    }

    let parsed = url::Url::parse(url).map_err(|_| Blocked("unparseable URL"))?;
    if parsed.username() != "" || parsed.password().is_some() || parsed.cannot_be_a_base() {
        return Err(Blocked("only http(s) without credentials"));
    }
    let host = match parsed.host() {
        Some(url::Host::Domain(name)) if !name.is_empty() => name.to_string(),
        Some(url::Host::Ipv4(addr)) => addr.to_string(),
        Some(url::Host::Ipv6(addr)) => addr.to_string(),
        _ => return Err(Blocked("only http(s) without credentials")),
    };
    let port = parsed
        .port()
        .unwrap_or_else(|| if parsed.scheme() == "https" { 443 } else { 80 });
    Ok(Origin {
        scheme: parsed.scheme().to_string(),
        host,
        port,
    })
}

pub fn parse_allowlist(value: &str) -> Result<HashSet<Origin>, String> {
    let mut origins = HashSet::new();
    for entry in value.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        if entry.contains('*') {
            return Err(format!("not an exact origin: {entry:?}"));
        }
        let origin =
            origin_of(entry).map_err(|e| format!("not an exact origin: {entry:?} ({e})"))?;
        let parsed =
            url::Url::parse(entry).map_err(|_| format!("not an exact origin: {entry:?}"))?;
        let path = parsed.path();
        if path != "/" && !path.is_empty() {
            return Err(format!("not an exact origin: {entry:?}"));
        }
        if parsed.query().is_some_and(|q| !q.is_empty())
            || parsed.fragment().is_some_and(|f| !f.is_empty())
        {
            return Err(format!("not an exact origin: {entry:?}"));
        }
        origins.insert(origin);
    }
    Ok(origins)
}

pub fn parse_target_url(url: &str) -> Result<(Origin, url::Url), Blocked> {
    let origin = origin_of(url)?;
    let parsed = url::Url::parse(url).map_err(|_| Blocked("unparseable URL"))?;
    Ok((origin, parsed))
}

pub fn request_target(url: &url::Url) -> String {
    let mut target = url.path().to_string();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(query) = url.query()
        && !query.is_empty()
    {
        target.push('?');
        target.push_str(query);
    }
    target
}

const V4_PRIVATE: &[(u32, u8)] = &[
    (0x0000_0000, 8),
    (0x0a00_0000, 8),
    (0x6440_0000, 10),
    (0x7f00_0000, 8),
    (0xa9fe_0000, 16),
    (0xac10_0000, 12),
    (0xc000_0000, 24),
    (0xc000_00aa, 31),
    (0xc000_0200, 24),
    (0xc0a8_0000, 16),
    (0xc612_0000, 15),
    (0xc633_6400, 24),
    (0xcb00_7100, 24),
    (0xf000_0000, 4),
    (0xffff_ffff, 32),
];

const V4_PUBLIC_NON_GLOBAL: &[(u32, u8)] = &[(0x6440_0000, 10)];

const V4_GLOBAL_EXCEPTIONS: &[(u32, u8)] = &[(0xc000_0009, 32), (0xc000_000a, 32)];

const V6_TUNNELS: &[([u16; 8], u8)] = &[
    ([0x0064, 0xff9b, 0, 0, 0, 0, 0, 0], 96),
    ([0x0064, 0xff9b, 0x0001, 0, 0, 0, 0, 0], 48),
    ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
    ([0, 0, 0, 0, 0, 0, 0, 0], 96),
];

const V6_PRIVATE: &[([u16; 8], u8)] = &[
    ([0, 0, 0, 0, 0, 0, 0, 1], 128),
    ([0, 0, 0, 0, 0, 0, 0, 0], 128),
    ([0, 0, 0, 0, 0, 0xffff, 0, 0], 96),
    ([0x0064, 0xff9b, 0x0001, 0, 0, 0, 0, 0], 48),
    ([0x0100, 0, 0, 0, 0, 0, 0, 0], 64),
    ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23),
    ([0x2001, 0x0db8, 0, 0, 0, 0, 0, 0], 32),
    ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
    ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),
    ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),
    ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),
    ([0xfec0, 0, 0, 0, 0, 0, 0, 0], 10),
];

const V6_GLOBAL_EXCEPTIONS: &[([u16; 8], u8)] = &[
    ([0x2001, 0x0001, 0, 0, 0, 0, 0, 1], 128),
    ([0x2001, 0x0001, 0, 0, 0, 0, 0, 2], 128),
    ([0x2001, 0x0003, 0, 0, 0, 0, 0, 0], 32),
    ([0x2001, 0x0004, 0x0112, 0, 0, 0, 0, 0], 48),
    ([0x2001, 0x0020, 0, 0, 0, 0, 0, 0], 28),
    ([0x2001, 0x0030, 0, 0, 0, 0, 0, 0], 28),
];

fn v4_contains(addr: u32, net: u32, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = if prefix >= 32 {
        u32::MAX
    } else {
        u32::MAX << (32 - prefix)
    };
    (addr & mask) == (net & mask)
}

fn v6_contains(addr: Ipv6Addr, net: [u16; 8], prefix: u8) -> bool {
    let segs = addr.segments();
    let full = (prefix / 16) as usize;
    if segs[..full] != net[..full] {
        return false;
    }
    let rem = prefix % 16;
    if rem != 0 {
        let mask = 0xffffu16 << (16 - rem);
        if (segs[full] & mask) != (net[full] & mask) {
            return false;
        }
    }
    true
}

fn v6_in_any(addr: Ipv6Addr, nets: &[([u16; 8], u8)]) -> bool {
    nets.iter()
        .any(|&(net, prefix)| v6_contains(addr, net, prefix))
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    if ip.is_multicast() {
        return false;
    }
    let addr = u32::from(ip);
    if V4_GLOBAL_EXCEPTIONS
        .iter()
        .any(|&(net, prefix)| v4_contains(addr, net, prefix))
    {
        return true;
    }
    if V4_PRIVATE
        .iter()
        .any(|&(net, prefix)| v4_contains(addr, net, prefix))
    {
        return false;
    }
    if V4_PUBLIC_NON_GLOBAL
        .iter()
        .any(|&(net, prefix)| v4_contains(addr, net, prefix))
    {
        return false;
    }
    true
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_v4(mapped);
    }
    if ip.is_multicast() || v6_in_any(ip, V6_TUNNELS) {
        return false;
    }
    if v6_in_any(ip, V6_GLOBAL_EXCEPTIONS) {
        return true;
    }
    if v6_in_any(ip, V6_PRIVATE) {
        return false;
    }
    v6_contains(ip, [0x2000, 0, 0, 0, 0, 0, 0, 0], 3)
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn map_ipv4_mapped(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

pub fn pinned_address_with<F>(host: &str, port: u16, resolve: F) -> Result<IpAddr, Blocked>
where
    F: FnOnce(&str, u16) -> Result<Vec<SocketAddr>, String>,
{
    if let Ok(literal) = IpAddr::from_str(host) {
        let literal = map_ipv4_mapped(literal);
        if is_never_allowed(literal) {
            return Err(Blocked("address is never allowed"));
        }
        return Ok(literal);
    }
    let addresses = resolve(host, port).map_err(|_| Blocked("name did not resolve"))?;
    if addresses.is_empty() {
        return Err(Blocked("name resolves to a non-public address"));
    }
    let mut first = None;
    for address in addresses {
        let ip = map_ipv4_mapped(address.ip());
        if !is_public(ip) {
            return Err(Blocked("name resolves to a non-public address"));
        }
        if first.is_none() {
            first = Some(ip);
        }
    }
    first.ok_or(Blocked("name resolves to a non-public address"))
}

fn is_never_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.is_multicast() || v4.is_unspecified(),
        IpAddr::V6(v6) => v6.is_unicast_link_local() || v6.is_multicast() || v6.is_unspecified(),
    }
}

pub fn pinned_address(host: &str, port: u16) -> Result<IpAddr, Blocked> {
    pinned_address_with(host, port, |host, port| {
        (host, port)
            .to_socket_addrs()
            .map(|iter| iter.collect())
            .map_err(|e| e.to_string())
    })
}

pub fn validate_token(token: &str) -> Result<(), String> {
    if token.len() >= 16
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(())
    } else {
        Err("token must be at least 16 characters of A-Z a-z 0-9 _ -".to_string())
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(value: &str) -> HashSet<Origin> {
        parse_allowlist(value).unwrap()
    }

    fn origin(scheme: &str, host: &str, port: u16) -> Origin {
        Origin {
            scheme: scheme.to_string(),
            host: host.to_string(),
            port,
        }
    }

    #[test]
    fn allowlist_is_exact_origins_only() {
        assert!(origins("").is_empty());
        assert_eq!(
            origins("https://A.example/, http://b.example:81"),
            HashSet::from([
                origin("https", "a.example", 443),
                origin("http", "b.example", 81)
            ])
        );
        for bad in [
            "a.example",
            "https://*.example",
            "https://a.example/path",
            "https://u@a.example",
            "ftp://a.example",
            "*",
        ] {
            assert!(parse_allowlist(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn origin_parsing_matches_strict_rules() {
        assert_eq!(
            origin_of("HTTP://127.0.0.1:80/x?y#z").unwrap(),
            origin("http", "127.0.0.1", 80)
        );
        assert_eq!(
            origin_of("https://[::1]:444/").unwrap(),
            origin("https", "::1", 444)
        );
        for bad in [
            "file:///etc/passwd",
            "data:text/html,x",
            "http://user@127.0.0.1/",
            "http://127.0.0.1\\@evil",
            "http://127.0.0.1/a b",
            "http://127.0.0.1/a\nb",
            "http://ex\u{e4}mple.com/",
            "http://:80/",
            "http://127.0.0.1:99999/",
        ] {
            assert!(origin_of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "255.255.255.255",
            "2001:db8::1",
            "fec0::1",
            "4000::1",
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(!is_public(ip), "{ip}");
            let resolved = vec![SocketAddr::new(ip, 80)];
            assert!(
                pinned_address_with("rebound.example", 80, |_, _| Ok(resolved)).is_err(),
                "{ip}"
            );
        }
        for ip in [
            "93.184.215.14",
            "192.0.0.9",
            "2001:4860:4860::8888",
            "::ffff:93.184.215.14",
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(is_public(ip), "{ip}");
        }
        for ip in [
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "0.0.0.0",
            "fe80::1",
            "224.0.0.1",
            "ff02::1",
        ] {
            assert!(
                pinned_address_with(ip, 80, |_, _| unreachable!()).is_err(),
                "{ip}"
            );
        }
        assert_eq!(
            pinned_address_with("10.0.0.1", 80, |_, _| unreachable!()).unwrap(),
            "10.0.0.1".parse::<IpAddr>().unwrap()
        );
        let mixed = vec![
            SocketAddr::from(([93, 184, 215, 14], 80)),
            SocketAddr::from(([127, 0, 0, 1], 80)),
        ];
        assert!(pinned_address_with("mixed.example", 80, |_, _| Ok(mixed)).is_err());
        let public = vec![
            SocketAddr::from(([93, 184, 215, 14], 80)),
            SocketAddr::from(([93, 184, 215, 15], 80)),
        ];
        assert_eq!(
            pinned_address_with("ok.example", 80, |_, _| Ok(public)).unwrap(),
            "93.184.215.14".parse::<IpAddr>().unwrap()
        );
        assert!(pinned_address_with("empty.example", 80, |_, _| Ok(vec![])).is_err());
    }

    #[test]
    fn request_target_keeps_path_and_nonempty_query() {
        let (_, parsed) = parse_target_url("http://a.test/x?y=1#frag").unwrap();
        assert_eq!(request_target(&parsed), "/x?y=1");
        let (_, parsed) = parse_target_url("http://a.test").unwrap();
        assert_eq!(request_target(&parsed), "/");
        let (_, parsed) = parse_target_url("http://a.test/path?#").unwrap();
        assert_eq!(request_target(&parsed), "/path");
    }

    #[test]
    fn tokens_and_constant_time_compare() {
        assert!(validate_token("test-token-0123456789").is_ok());
        for bad in ["", "short", "has space 12345678", "uni\u{e4}code-12345678"] {
            assert!(validate_token(bad).is_err(), "{bad}");
        }
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
