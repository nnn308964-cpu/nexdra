//! Outbound-request guard for network adapters (SSRF and redirect handling).
//!
//! STATUS: IMPLEMENTED + TESTED as a pure library. No network adapter ships, so nothing calls it in a stock host yet; an
//! adapter must call `check_url` before connecting, `check_ip` on EVERY address the name resolves to and connect to that
//! checked address (so a second DNS answer cannot swap in an internal one), and `next_redirect` for each redirect.
//! Rules: only http(s); no credentials in the URL; no ambiguous numeric hosts; the host must be on the allow-list when one
//! is set; loopback, private, link-local (including cloud metadata 169.254.169.254), CGNAT, multicast, unspecified,
//! broadcast and IPv6 unique-local/link-local/mapped-private addresses are refused; redirects are bounded, never downgrade
//! https to http, and leave the original host only when the policy allows it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub allow_http: bool,
    /// Exact host names (lower case) or `*.suffix`. Empty: any public host.
    pub allowed_hosts: Vec<String>,
    pub max_redirects: usize,
    pub follow_cross_host: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy { allow_http: false, allowed_hosts: vec![], max_redirects: 3, follow_cross_host: false }
    }
}

pub fn parse_url(s: &str) -> Result<Url, String> {
    if s.chars().any(|c| c.is_control() || c == ' ' || c == '\\') {
        return Err("the URL contains control characters, spaces or backslashes".into());
    }
    let (scheme, rest) = s.split_once("://").ok_or("the URL has no scheme")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("scheme {} is not allowed (http and https only)", scheme));
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return Err("credentials in the URL are not allowed".into());
    }
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        let (h, after) = r.split_once(']').ok_or("unterminated IPv6 literal")?;
        (h.to_string(), after.strip_prefix(':').map(|p| p.to_string()))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.to_string())),
            None => (authority.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err("the URL has no host".into());
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| "bad port".to_string())?,
        None => {
            if scheme == "https" {
                443
            } else {
                80
            }
        }
    };
    let path = if tail.is_empty() { "/".to_string() } else { tail.split('#').next().unwrap_or("/").to_string() };
    Ok(Url { scheme, host: host.to_ascii_lowercase().trim_end_matches('.').to_string(), port, path })
}

/// Why an address must not be contacted, or None when it is public.
pub fn ip_refusal(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(a) => v4_refusal(a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return v4_refusal(m);
            }
            let s = a.segments();
            if a == Ipv6Addr::LOCALHOST {
                Some("loopback address")
            } else if a.is_unspecified() {
                Some("unspecified address")
            } else if a.is_multicast() {
                Some("multicast address")
            } else if s[0] & 0xfe00 == 0xfc00 {
                Some("unique-local (private) IPv6 address")
            } else if s[0] & 0xffc0 == 0xfe80 {
                Some("link-local IPv6 address")
            } else if s[0] == 0x2001 && s[1] == 0x0db8 {
                Some("documentation address")
            } else {
                None
            }
        }
    }
}

fn v4_refusal(a: Ipv4Addr) -> Option<&'static str> {
    let o = a.octets();
    if a.is_loopback() {
        Some("loopback address")
    } else if a.is_unspecified() {
        Some("unspecified address")
    } else if a.is_broadcast() {
        Some("broadcast address")
    } else if a.is_multicast() {
        Some("multicast address")
    } else if a.is_link_local() {
        Some("link-local address (includes the cloud metadata service)")
    } else if a.is_private() {
        Some("private network address")
    } else if o[0] == 100 && (64..=127).contains(&o[1]) {
        Some("carrier-grade NAT address")
    } else if o[0] == 0 {
        Some("'this network' address")
    } else if o[0] >= 240 {
        Some("reserved address")
    } else {
        None
    }
}

pub fn check_ip(ip: IpAddr) -> Result<(), String> {
    match ip_refusal(ip) {
        Some(why) => Err(format!("{} is refused: {}", ip, why)),
        None => Ok(()),
    }
}

fn host_allowed(host: &str, allowed: &[String]) -> bool {
    allowed.is_empty() || allowed.iter().any(|a| a == host || a.strip_prefix("*.").map(|suf| host.ends_with(&format!(".{}", suf))).unwrap_or(false))
}

/// Static checks that need no DNS. The caller still has to `check_ip` every resolved address.
pub fn check_url(raw: &str, policy: &Policy) -> Result<Url, String> {
    let u = parse_url(raw)?;
    if u.scheme == "http" && !policy.allow_http {
        return Err("plain http is not allowed".into());
    }
    if let Ok(ip) = u.host.parse::<IpAddr>() {
        check_ip(ip)?;
    } else {
        // Numeric-looking names (2130706433, 0x7f.1, 017700000001) are how loopback hides: refuse anything that is not a real name.
        let numeric_like = u.host.split('.').all(|p| !p.is_empty() && (p.chars().all(|c| c.is_ascii_digit()) || p.starts_with("0x")));
        if numeric_like {
            return Err("an ambiguous numeric host is refused; use a name or a standard dotted address".into());
        }
        if u.host == "localhost" || u.host.ends_with(".localhost") || u.host.ends_with(".local") || u.host.ends_with(".internal") || !u.host.contains('.') {
            return Err(format!("{} is a local name and is refused", u.host));
        }
    }
    if !host_allowed(&u.host, &policy.allowed_hosts) {
        return Err(format!("{} is not on the allowed host list", u.host));
    }
    Ok(u)
}

/// The next URL to follow for a redirect, or why it must not be followed. `count` is the number already followed.
pub fn next_redirect(policy: &Policy, from: &Url, location: &str, count: usize) -> Result<Url, String> {
    if count >= policy.max_redirects {
        return Err(format!("more than {} redirects", policy.max_redirects));
    }
    let abs = if location.contains("://") {
        location.to_string()
    } else if let Some(p) = location.strip_prefix('/') {
        format!("{}://{}:{}/{}", from.scheme, bracket(&from.host), from.port, p)
    } else {
        return Err("a relative redirect without a leading slash is refused".into());
    };
    let to = check_url(&abs, policy)?;
    if from.scheme == "https" && to.scheme == "http" {
        return Err("a redirect from https to http is refused".into());
    }
    if to.host != from.host && !policy.follow_cross_host {
        return Err(format!("a redirect to another host ({}) is refused", to.host));
    }
    Ok(to)
}

fn bracket(h: &str) -> String {
    if h.contains(':') {
        format!("[{}]", h)
    } else {
        h.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p() -> Policy {
        Policy::default()
    }

    #[test]
    fn public_https_is_accepted_and_parsed() {
        let u = check_url("https://API.Example.com:8443/v1/x?q=1#f", &p()).unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str()), ("api.example.com", 8443, "/v1/x?q=1"));
        assert_eq!(check_url("https://example.com", &p()).unwrap().port, 443);
    }
    #[test]
    fn internal_and_metadata_addresses_are_refused() {
        for bad in [
            "https://127.0.0.1/",
            "https://10.1.2.3/",
            "https://192.168.0.1/",
            "https://172.16.5.5/",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/",
            "https://0.0.0.0/",
            "https://[::1]/",
            "https://[fd00::1]/",
            "https://[fe80::1]/",
            "https://[::ffff:127.0.0.1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://224.0.0.1/",
        ] {
            assert!(check_url(bad, &p()).is_err(), "{} must be refused", bad);
        }
        assert!(check_url("https://8.8.8.8/", &p()).is_ok());
    }
    #[test]
    fn disguised_loopback_and_local_names_are_refused() {
        for bad in
            ["https://2130706433/", "https://0x7f.1/", "https://017700000001/", "https://localhost/", "https://a.localhost/", "https://printer.local/", "https://db.internal/", "https://intranet/"]
        {
            assert!(check_url(bad, &p()).is_err(), "{} must be refused", bad);
        }
    }
    #[test]
    fn malformed_urls_credentials_and_schemes_are_refused() {
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com/",
            "https://user:pw@example.com/",
            "https://exa mple.com/",
            "https:///x",
            "example.com",
            "https://example.com:99999/",
            "https://example.com\\@evil.com/",
            "https://[::1/",
        ] {
            assert!(check_url(bad, &p()).is_err(), "{} must be refused", bad);
        }
        assert!(check_url("http://example.com/", &p()).is_err());
        assert!(check_url("http://example.com/", &Policy { allow_http: true, ..p() }).is_ok());
    }
    #[test]
    fn the_allow_list_is_exact_or_a_suffix() {
        let pol = Policy { allowed_hosts: vec!["api.example.com".into(), "*.corp.test".into()], ..p() };
        assert!(check_url("https://api.example.com/", &pol).is_ok());
        assert!(check_url("https://x.corp.test/", &pol).is_ok());
        assert!(check_url("https://evilcorp.test/", &pol).is_err());
        assert!(check_url("https://example.com/", &pol).is_err());
    }
    #[test]
    fn resolved_addresses_are_checked_too() {
        assert!(check_ip("93.184.216.34".parse().unwrap()).is_ok());
        assert!(check_ip("10.0.0.7".parse().unwrap()).unwrap_err().contains("private"));
    }
    #[test]
    fn redirects_are_bounded_never_downgrade_and_stay_on_host() {
        let pol = Policy { allow_http: true, ..p() };
        let from = check_url("https://example.com/a", &pol).unwrap();
        assert_eq!(next_redirect(&pol, &from, "/b", 0).unwrap().path, "/b");
        assert!(next_redirect(&pol, &from, "http://example.com/b", 0).unwrap_err().contains("https to http"));
        assert!(next_redirect(&pol, &from, "https://other.com/", 0).unwrap_err().contains("another host"));
        assert!(next_redirect(&Policy { follow_cross_host: true, ..pol.clone() }, &from, "https://other.com/", 0).is_ok());
        assert!(next_redirect(&pol, &from, "https://127.0.0.1/", 0).is_err());
        assert!(next_redirect(&pol, &from, "/b", 3).unwrap_err().contains("redirects"));
        assert!(next_redirect(&pol, &from, "b", 0).is_err());
    }
}
