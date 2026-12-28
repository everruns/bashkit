//! Network layer for Bashkit
//!
//! Provides secure HTTP access with URL allowlists for `curl` and `wget` builtins.
//!
//! This module requires the `http_client` feature to be enabled.
//!
//! # Security Model
//!
//! - **Disabled by default**: Network access requires explicit allowlist configuration
//! - **URL allowlist**: Only URLs matching configured patterns are permitted
//! - **Scheme enforcement**: HTTPS/HTTP schemes are validated
//! - **Response size limits**: Default 10MB limit prevents memory exhaustion
//! - **Timeouts**: 30 second default prevents hanging on slow servers
//! - **No automatic redirects**: Prevents allowlist bypass via redirect chains
//! - **Zip bomb protection**: Compressed responses are size-limited during decompression
//! - **Request signing** (opt-in, `bot-auth` feature): Ed25519 signatures per RFC 9421 on all outbound requests
//!
//! # Usage
//!
//! Configure network access using [`NetworkAllowlist`] with [`crate::Bash::builder`]:
//!
//! ```rust,ignore
//! use bashkit::{Bash, NetworkAllowlist};
//!
//! let mut bash = Bash::builder()
//!     .network(NetworkAllowlist::new()
//!         .allow("https://api.example.com")
//!         .allow("https://cdn.example.com/assets/"))
//!     .build();
//!
//! // Now curl/wget can access allowed URLs
//! let result = bash.exec("curl -s https://api.example.com/data").await?;
//! ```
//!
//! # Allowlist Patterns
//!
//! The allowlist supports several matching modes:
//!
//! - **Exact host**: `https://api.example.com` - matches only this host
//! - **Path prefix**: `https://api.example.com/v1/` - matches URLs under this path
//! - **Port specific**: `https://api.example.com:8443` - matches specific port
//! - **Allow all** (use with caution): [`NetworkAllowlist::allow_all()`]
//!
//! # curl/wget Builtins
//!
//! When the `http_client` feature is enabled and an allowlist is configured,
//! the following builtins become functional:
//!
//! ## curl
//!
//! ```bash
//! # GET request
//! curl -s https://api.example.com/data
//!
//! # POST with data
//! curl -X POST -d '{"key":"value"}' -H "Content-Type: application/json" https://api.example.com
//!
//! # Save to file
//! curl -o /tmp/data.json https://api.example.com/data
//!
//! # With authentication
//! curl -u user:pass https://api.example.com/private
//!
//! # Request compressed response
//! curl --compressed https://api.example.com/large-data
//! ```
//!
//! ## wget
//!
//! ```bash
//! # Download file
//! wget -O /tmp/file.txt https://cdn.example.com/file.txt
//!
//! # Check if URL exists
//! wget --spider https://cdn.example.com/file.txt
//!
//! # POST request
//! wget --post-data='key=value' -O - https://api.example.com/submit
//! ```

mod allowlist;

#[cfg(feature = "bot-auth")]
pub mod bot_auth;

#[cfg(all(
    feature = "http_client",
    unix,
    not(target_family = "wasm"),
    not(target_vendor = "apple"),
    not(target_os = "android")
))]
mod bundled_roots;
#[cfg(feature = "http_client")]
mod client;

#[cfg(feature = "http_client")]
mod transport;

#[allow(unused_imports)] // UrlMatch is used internally but may not be exported
pub use allowlist::{NetworkAllowlist, UrlMatch, is_private_ip};

#[cfg(feature = "bot-auth")]
pub use bot_auth::{BotAuthConfig, BotAuthError, BotAuthPublicKey, derive_bot_auth_public_key};

#[cfg(all(feature = "http_client", feature = "mcpfs"))]
pub(crate) use client::MAX_TIMEOUT_SECS;
#[cfg(feature = "http_client")]
pub use client::{HttpClient, HttpLimits, Method, Response};

#[cfg(feature = "http_client")]
pub use transport::{
    HttpStreamingResponse, HttpTransport, HttpTransportError, HttpTransportRequest,
};

/// Headers the host (or reqwest) owns; caller-supplied values are dropped
/// before hooks, credential injection and transport dispatch.
///
/// THREAT[TM-NET-031]: a script-chosen `Host` sent to an allowlisted IP
/// reaches whichever virtual host it names, carrying credentials injected
/// for the allowlisted name. Framing and proxy headers would let a script
/// smuggle requests or authenticate to an egress proxy.
#[cfg(any(feature = "http_client", feature = "cpython"))]
pub(crate) const HOST_OWNED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "proxy-connection",
    "proxy-authorization",
];

/// Whether `name` (any case) is in [`HOST_OWNED_HEADERS`].
#[cfg(any(feature = "http_client", feature = "cpython"))]
pub(crate) fn is_host_owned_header(name: &str) -> bool {
    HOST_OWNED_HEADERS
        .iter()
        .any(|owned| owned.eq_ignore_ascii_case(name.trim()))
}
