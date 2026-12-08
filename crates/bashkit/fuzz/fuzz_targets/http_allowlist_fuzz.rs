//! Fuzz target for `NetworkAllowlist` URL parsing and SSRF invariants.
//!
//! Exercises URL parsing, scheme enforcement, authority/backslash confusion,
//! IPv4/IPv6 special-purpose private IP blocking (TM-NET-034), and arbitrary
//! allowlist pattern matching with zero network I/O.
//!
//! Run with: cargo +nightly fuzz run http_allowlist_fuzz -- -max_total_time=300

#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use bashkit::NetworkAllowlist;
use libfuzzer_sys::fuzz_target;
use url::{Host, Url};

fn is_private_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 0                                      // 0.0.0.0/8 ("this network")
        || v4.is_loopback()                        // 127.0.0.0/8
        || v4.is_private()                         // 10/8, 172.16/12, 192.168/16
        || v4.is_documentation()                   // TEST-NET-1/2/3
        || v4.is_link_local()                      // 169.254.0.0/16 (cloud metadata)
        || (o[0] == 100 && (o[1] & 0xC0) == 64)    // 100.64.0.0/10 (CGNAT)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
        || (o[0] == 198 && (o[1] & 0xFE) == 18)    // 198.18.0.0/15
        || o[0] >= 224 // multicast, reserved, broadcast
}

fn is_private_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_private_v4(v4);
    }
    let seg = v6.segments();
    if let Some(v4) = v6.to_ipv4()
        && seg[..6].iter().all(|s| *s == 0)
        && seg[6] != 0
    {
        return is_private_v4(v4);
    }
    if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let o = v6.octets();
        return is_private_v4(Ipv4Addr::new(o[12], o[13], o[14], o[15]));
    }
    if seg[0] == 0x2002 {
        let o = v6.octets();
        return is_private_v4(Ipv4Addr::new(o[2], o[3], o[4], o[5]));
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || seg[..7] == [0, 0, 0, 0, 0, 0, 0]
        || seg[..6] == [0, 0, 0, 0, 0xffff, 0]
        || seg[..4] == [0x100, 0, 0, 0]
        || seg[..2] == [0x2001, 0]
        || seg[..3] == [0x2001, 2, 0]
        || (seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0010)
        || (seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0020)
        || seg[..2] == [0x2001, 0xdb8]
        || (seg[0] == 0x3fff && (seg[1] & 0xf000) == 0)
        || seg[0] == 0x5f00
        || seg[..3] == [0x64, 0xff9b, 1]
        || (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xffc0) == 0xfec0
        || (seg[0] & 0xff00) == 0xff00
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_v4(v4),
        IpAddr::V6(v6) => is_private_v6(v6),
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.len() > 2048 {
        return;
    }

    let (pattern, url) = match input.find('\n') {
        Some(pos) => (&input[..pos], &input[pos + 1..]),
        None => ("https://api.example.com/v1/", input),
    };

    // 1. Default empty allowlist must never allow any URL.
    let empty = NetworkAllowlist::new();
    assert!(
        !empty.is_allowed(url),
        "[http_allowlist_fuzz] empty allowlist allowed {url:?}"
    );

    // 2. allow_all() must still enforce http/https schemes and block private
    // literal IPs (TM-NET-034, including decimal/octal IPv4 and IPv6 forms
    // normalized by WHATWG URL parsing).
    let allow_all = NetworkAllowlist::allow_all();
    if allow_all.is_allowed(url) {
        let parsed = Url::parse(url).unwrap_or_else(|e| {
            panic!("[http_allowlist_fuzz] allow_all permitted unparseable URL {url:?}: {e}")
        });
        assert!(
            matches!(parsed.scheme(), "http" | "https"),
            "[http_allowlist_fuzz] allow_all permitted non-http(s) URL {url:?}"
        );
        let literal_ip = match parsed.host() {
            Some(Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
            Some(Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
            _ => None,
        };
        if let Some(ip) = literal_ip {
            assert!(
                !is_private_ip(ip),
                "[http_allowlist_fuzz] allow_all permitted private/reserved IP {ip} via {url:?}"
            );
        }
    }

    // 3. Fixed allowlist entry and arbitrary caller-supplied pattern must never panic.
    let fixed = NetworkAllowlist::new().allow("https://api.example.com/v1/");
    let _ = fixed.check(url);

    let custom = NetworkAllowlist::new().allow(pattern);
    let _ = custom.check(url);
});
