//! Fuzz target for `NetworkAllowlist` URL parsing and SSRF invariants.
//!
//! Exercises URL parsing, scheme enforcement, authority/backslash confusion,
//! IPv4/IPv6 special-purpose private IP blocking (TM-NET-034), and arbitrary
//! allowlist pattern matching with zero network I/O.
//!
//! Run with: cargo +nightly fuzz run http_allowlist_fuzz -- -max_total_time=300

#![no_main]

use bashkit::NetworkAllowlist;
use libfuzzer_sys::fuzz_target;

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
    // literal IPs (TM-NET-034).
    let allow_all = NetworkAllowlist::allow_all();
    if allow_all.is_allowed(url) {
        let lower = url.trim().to_ascii_lowercase();
        assert!(
            lower.starts_with("http://") || lower.starts_with("https://"),
            "[http_allowlist_fuzz] allow_all permitted non-http(s) URL {url:?}"
        );
        assert!(
            !lower.contains("[::1]") && !lower.contains("[::ffff:127.0.0.1]"),
            "[http_allowlist_fuzz] allow_all permitted loopback IPv6 literal {url:?}"
        );
    }

    // 3. Fixed allowlist entry and arbitrary caller-supplied pattern must never panic.
    let fixed = NetworkAllowlist::new().allow("https://api.example.com/v1/");
    let _ = fixed.check(url);

    let custom = NetworkAllowlist::new().allow(pattern);
    let _ = custom.check(url);
});
