//! SSRF guard (§17.2): pure URL checks, DNS resolution verification, and redirect hops.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use reqwest::Url;

/// The pure half of the §17.2 SSRF guard: no I/O, so 5b's router can
/// reuse it directly. Refuses anything that is not `http`/`https`, URLs
/// without a host, `localhost` (any case, and `*.localhost`), and any
/// host that is an IP literal in a private, loopback, link-local,
/// multicast, or otherwise reserved range.
///
/// A bare domain name passes this check — it must still go through
/// [`resolve_and_check`] (DNS: every resolved address checked) before a
/// connection is made. `web_fetch` does exactly that, on every redirect
/// hop.
pub fn is_url_allowed(url: &Url) -> Result<(), String> {
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(format!("refused: scheme '{other}' is not http/https")),
    }
    let Some(host) = url.host_str() else {
        return Err("refused: URL has no host".to_owned());
    };
    // IPv6 literals serialize with brackets; strip them for parsing.
    let host = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return ip_is_allowed(ip);
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err(format!("refused: '{host}' is a local hostname"));
    }
    Ok(())
}

/// The resolving half of the guard: [`is_url_allowed`] plus DNS. The
/// hostname is resolved and **every** address is checked — a name that
/// resolves to one public and one private address is refused, and so is
/// a name whose only "private-looking" form is a DNS rebinding away.
pub async fn resolve_and_check(url: &Url) -> Result<(), String> {
    is_url_allowed(url)?;
    let Some(host) = url.host_str() else {
        return Err("URL has no host".to_owned());
    };
    let host = host.trim_matches(|c| c == '[' || c == ']');
    if host.parse::<IpAddr>().is_ok() {
        // The literal itself was already checked by `is_url_allowed`.
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(0);
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("DNS lookup for '{host}' failed: {e}"))?;
    let mut resolved = 0;
    for addr in addrs {
        resolved += 1;
        // EVERY resolved address, not just the first.
        ip_is_allowed(addr.ip())?;
    }
    if resolved == 0 {
        return Err(format!("DNS returned no addresses for '{host}'"));
    }
    Ok(())
}

/// Resolve one redirect hop (`Location` header value against the URL it
/// came from). Pure; the caller routes the result back through the guard.
pub(super) fn next_hop(base: &Url, location: &str) -> Result<Url, String> {
    base.join(location).map_err(|e| format!("{e}"))
}

pub(super) fn ip_is_allowed(ip: IpAddr) -> Result<(), String> {
    let refused = match ip {
        IpAddr::V4(v4) => ipv4_refused_range(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => ipv4_refused_range(v4),
            None => ipv6_refused_range(v6),
        },
    };
    match refused {
        Some(range) => Err(format!("refused: {ip} is in {range}")),
        None => Ok(()),
    }
}

/// The §17.2 list plus the other reserved/non-routable IPv4 blocks.
fn ipv4_refused_range(ip: Ipv4Addr) -> Option<&'static str> {
    let [a, b, c, _] = ip.octets();
    if a == 0 {
        return Some("0.0.0.0/8 (unspecified)");
    }
    if a == 10 {
        return Some("10.0.0.0/8 (private)");
    }
    if a == 127 {
        return Some("127.0.0.0/8 (loopback)");
    }
    if a == 169 && b == 254 {
        return Some("169.254.0.0/16 (link-local, incl. cloud metadata)");
    }
    if a == 172 && (16..=31).contains(&b) {
        return Some("172.16.0.0/12 (private)");
    }
    if a == 192 && b == 0 && c == 0 {
        return Some("192.0.0.0/24 (reserved)");
    }
    if a == 192 && b == 0 && c == 2 {
        return Some("192.0.2.0/24 (TEST-NET-1, documentation)");
    }
    if a == 192 && b == 168 {
        return Some("192.168.0.0/16 (private)");
    }
    if a == 198 && (b == 18 || b == 19) {
        return Some("198.18.0.0/15 (benchmarking)");
    }
    if a == 198 && b == 51 && c == 100 {
        return Some("198.51.100.0/24 (TEST-NET-2, documentation)");
    }
    if a == 203 && b == 0 && c == 113 {
        return Some("203.0.113.0/24 (TEST-NET-3, documentation)");
    }
    if a == 100 && (64..=127).contains(&b) {
        return Some("100.64.0.0/10 (CGNAT)");
    }
    if (224..240).contains(&a) {
        return Some("224.0.0.0/4 (multicast)");
    }
    if a >= 240 {
        return Some("240.0.0.0/4 (reserved/broadcast)");
    }
    None
}

/// The IPv6 counterparts of the refused ranges (an IPv4-mapped address
/// is checked as IPv4 by [`ip_is_allowed`]).
fn ipv6_refused_range(ip: Ipv6Addr) -> Option<&'static str> {
    let seg = ip.segments();
    if ip.is_unspecified() {
        return Some(":: (unspecified)");
    }
    if ip.is_loopback() {
        return Some("::1/128 (loopback)");
    }
    if (seg[0] & 0xffc0) == 0xfe80 {
        return Some("fe80::/10 (link-local)");
    }
    if (seg[0] & 0xfe00) == 0xfc00 {
        return Some("fc00::/7 (unique local)");
    }
    if (seg[0] & 0xff00) == 0xff00 {
        return Some("ff00::/8 (multicast)");
    }
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return Some("2001:db8::/32 (documentation)");
    }
    None
}
