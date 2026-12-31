//! HTTP client for secure network access.
//!
//! Provides a virtual HTTP client that respects the allowlist with
//! security mitigations for common HTTP attacks.
//!
//! # Security Mitigations
//!
//! This module mitigates the following threats (see `knowledge/security/threat-model.md`):
//!
//! - **TM-NET-008**: Large response DoS → `max_response_bytes` limit (10MB default)
//! - **TM-NET-009**: Connection hang → connect timeout (10s)
//! - **TM-NET-010**: Slowloris attack → read timeout (30s)
//! - **TM-NET-011**: Redirect bypass → `Policy::none()` disables auto-redirect
//! - **TM-NET-012**: Chunked encoding bomb → streaming size check
//! - **TM-NET-013**: Gzip/compression bomb → auto-decompression disabled
//! - **TM-NET-014**: DNS rebind via redirect → manual redirect requires allowlist check
//! - **TM-NET-033**: Host proxy leakage → `.no_proxy()` ignores host `HTTP_PROXY`/`HTTPS_PROXY`
//! - **TM-NET-002 (TOCTOU)**: DNS rebinding between pre-resolve check and actual connect →
//!   private-IP filtering installed as reqwest's DNS resolver, so the connection path itself
//!   refuses to dial any private/reserved IP, even if DNS answers diverge between checks.
//!
//! wasm has no sockets: only an injected [`HttpTransport`] sends there; policy still runs.

#[cfg(not(target_family = "wasm"))]
use reqwest::Client;
#[cfg(not(target_family = "wasm"))]
use reqwest::dns::{Name, Resolve, Resolving};
use std::net::IpAddr;
#[cfg(not(target_family = "wasm"))]
use std::net::SocketAddr;
use std::sync::Arc;
#[cfg(not(target_family = "wasm"))]
use std::sync::OnceLock;
use std::time::Duration;

use super::allowlist::{NetworkAllowlist, UrlMatch, is_private_ip};
#[cfg(feature = "mcpfs")]
use super::transport::HttpStreamingResponse;
#[cfg(all(feature = "mcpfs", not(target_family = "wasm")))]
use super::transport::HttpTransportError;
use super::transport::{HttpTransport, HttpTransportRequest};
use crate::error::{Error, Result};

/// Header syntax as reqwest checks it, keeping spelling, order and duplicates.
fn validate_header(name: &str, value: &str) -> Result<()> {
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !name_ok {
        return Err(Error::Network("invalid HTTP header name".to_string()));
    }
    if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(Error::Network("invalid HTTP header value".to_string()));
    }
    Ok(())
}

/// THREAT[TM-NET-002 TOCTOU]: DNS resolver wrapper that rejects any
/// hostname whose addresses include a private/reserved IP at connect time.
///
/// The pre-resolve check in `enforce_url_security` cannot bind the validated
/// IP to the actual connection because reqwest re-resolves the hostname when
/// `send()` runs. An attacker controlling DNS for an allowed hostname can
/// answer with a public IP during the check and then a private/internal IP
/// during the connect ("DNS rebinding"). Installing this resolver in the
/// reqwest client moves the policy onto the connection path, so the connect
/// itself refuses to dial private addresses regardless of pre-check timing.
#[cfg(not(target_family = "wasm"))]
struct PrivateIpFilteringResolver;

#[cfg(not(target_family = "wasm"))]
impl Resolve for PrivateIpFilteringResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_string();
            // Use port 0 in the lookup; reqwest documents that explicit URL
            // ports override the resolved port, and otherwise scheme-default
            // ports are substituted. Port 0 is a valid placeholder.
            let lookup_target = format!("{}:0", host);
            let resolved = tokio::net::lookup_host(lookup_target.as_str())
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;

            let addrs: Vec<SocketAddr> = resolved.collect();
            let mut filtered: Vec<SocketAddr> = Vec::with_capacity(addrs.len());
            for addr in addrs {
                if !is_private_ip(&addr.ip()) {
                    filtered.push(addr);
                }
            }

            if filtered.is_empty() {
                let msg = format!(
                    "access denied: '{}' resolves only to private/reserved IPs (SSRF protection)",
                    host
                );
                return Err(msg.into());
            }

            let iter: Box<dyn Iterator<Item = SocketAddr> + Send> = Box::new(filtered.into_iter());
            Ok(iter)
        })
    }
}

/// Default maximum response body size (10 MB)
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

/// Default request timeout (30 seconds)
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// Maximum allowed timeout (10 minutes) - prevents resource exhaustion from very long timeouts
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// Minimum allowed timeout (1 second) - prevents instant timeouts that waste resources
pub const MIN_TIMEOUT_SECS: u64 = 1;

/// Per-request HTTP resource limits selected independently from URL policy.
#[derive(Debug, Clone)]
pub struct HttpLimits {
    /// Default wall-clock budget for a request.
    pub timeout: Duration,
    /// Maximum response body bytes retained in memory.
    pub max_response_bytes: usize,
}

impl Default for HttpLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

impl HttpLimits {
    /// Set the default request timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the maximum response body size.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes;
        self
    }
}

/// The pooled client, built on first use.
///
/// Important decision: `HttpClient` holds it as a trait object, so its type is
/// not part of every future that borrows an `HttpClient`. rustc proves `Send`
/// for each async function anew, and with the plain `reqwest::Client` it walked
/// all of reqwest and hyper hundreds of times.
#[cfg(not(target_family = "wasm"))]
trait PooledClient: Send + Sync {
    #[cfg(test)]
    fn get(&self) -> Option<&BuiltClient>;
    fn get_or_build(&self, timeout: Duration, block_private_ips: bool) -> &BuiltClient;
}

#[cfg(not(target_family = "wasm"))]
type BuiltClient = std::result::Result<Client, String>;

#[cfg(not(target_family = "wasm"))]
impl PooledClient for OnceLock<BuiltClient> {
    #[cfg(test)]
    fn get(&self) -> Option<&BuiltClient> {
        OnceLock::get(self)
    }

    fn get_or_build(&self, timeout: Duration, block_private_ips: bool) -> &BuiltClient {
        self.get_or_init(|| build_client(timeout, None, block_private_ips))
    }
}

/// HTTP client with allowlist-based access control.
///
/// # Security Features
///
/// - URL allowlist enforcement
/// - Response size limits to prevent memory exhaustion
/// - Configurable timeouts to prevent hanging
/// - No automatic redirect following (to prevent allowlist bypass)
pub struct HttpClient {
    scope: Option<Arc<crate::execution_capability::ExecutionScope>>,
    #[cfg(not(target_family = "wasm"))]
    client: Arc<dyn PooledClient>,
    /// Connections for [`Self::for_other_runtime`].
    #[cfg(not(target_family = "wasm"))]
    outside_client: Arc<dyn PooledClient>,
    allowlist: Arc<NetworkAllowlist>,
    default_timeout: Duration,
    /// Maximum response body size in bytes
    max_response_bytes: usize,
    /// Optional custom transport that replaces the built-in reqwest path
    transport: Option<Arc<dyn HttpTransport>>,
    /// Optional bot-auth config for transparent request signing
    #[cfg(feature = "bot-auth")]
    bot_auth: Option<Arc<super::bot_auth::BotAuthConfig>>,
    /// Interceptor hooks fired before each HTTP request
    before_http: Arc<[crate::hooks::Interceptor<crate::hooks::HttpRequestEvent>]>,
    /// Interceptor hooks fired after each HTTP response
    after_http: Arc<[crate::hooks::Interceptor<crate::hooks::HttpResponseEvent>]>,
}

/// HTTP request method
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
    Head,
    Patch,
}

impl Method {
    #[cfg(not(target_family = "wasm"))]
    fn as_reqwest(self) -> reqwest::Method {
        match self {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
            Method::Head => reqwest::Method::HEAD,
            Method::Patch => reqwest::Method::PATCH,
        }
    }

    /// The method with this name, in any case. `None` if it is not supported.
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Get,
            Self::Post,
            Self::Put,
            Self::Delete,
            Self::Head,
            Self::Patch,
        ]
        .into_iter()
        .find(|method| method.as_str().eq_ignore_ascii_case(name))
    }

    /// The method name in canonical uppercase form (`"GET"`, `"POST"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Patch => "PATCH",
        }
    }
}

/// HTTP response
#[derive(Debug)]
pub struct Response {
    /// HTTP status code
    pub status: u16,
    /// Response headers (key-value pairs)
    pub headers: Vec<(String, String)>,
    /// Response body
    pub body: Vec<u8>,
}

impl Response {
    /// Get the body as a UTF-8 string (lossy)
    pub fn body_string(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Check if the response was successful (2xx status)
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A request that passed every policy step.
struct Admitted {
    url: String,
    headers: Vec<(String, String)>,
    signing_headers: Vec<(String, String)>,
    pinned_addrs: Vec<IpAddr>,
}

impl HttpClient {
    // TM-ISO-027: share the connection pool and policy but bind every clone
    // handed to a scoped builtin to this execution, including pending I/O.
    pub(crate) fn scoped(
        &self,
        scope: Arc<crate::execution_capability::ExecutionScope>,
    ) -> Arc<Self> {
        Arc::new(Self {
            scope: Some(scope),
            ..self.share()
        })
    }

    /// The same client: policy, hooks and connections.
    fn share(&self) -> Self {
        Self {
            scope: self.scope.clone(),
            #[cfg(not(target_family = "wasm"))]
            client: self.client.clone(),
            #[cfg(not(target_family = "wasm"))]
            outside_client: self.outside_client.clone(),
            allowlist: self.allowlist.clone(),
            default_timeout: self.default_timeout,
            max_response_bytes: self.max_response_bytes,
            transport: self.transport.clone(),
            #[cfg(feature = "bot-auth")]
            bot_auth: self.bot_auth.clone(),
            before_http: self.before_http.clone(),
            after_http: self.after_http.clone(),
        }
    }

    /// This client for requests that run on another async runtime than the
    /// shell's, as those of a host callback do.
    ///
    /// Policy, hooks and limits are the same, the open connections are not. A
    /// connection is driven by the runtime that opened it, and a synchronous
    /// callback blocks the shell's: a request on one of its connections would
    /// wait for the callback that waits for it.
    #[must_use]
    pub fn for_other_runtime(&self) -> Self {
        Self {
            #[cfg(not(target_family = "wasm"))]
            client: self.outside_client.clone(),
            ..self.share()
        }
    }

    fn check_scope(&self) -> Result<()> {
        if let Some(scope) = &self.scope {
            scope
                .ensure_active()
                .map_err(|err| Error::Network(err.to_string()))?;
        }
        Ok(())
    }

    /// Create a new HTTP client with the given allowlist.
    ///
    /// Uses default security settings:
    /// - 30 second timeout
    /// - 10 MB max response size
    /// - No automatic redirects
    pub fn new(allowlist: NetworkAllowlist) -> Self {
        Self::with_limits(allowlist, HttpLimits::default())
    }

    /// Create a client from a typed HTTP limit bundle.
    pub fn with_limits(allowlist: NetworkAllowlist, limits: HttpLimits) -> Self {
        Self::with_config(allowlist, limits.timeout, limits.max_response_bytes)
    }

    /// Create a client with custom timeout.
    pub fn with_timeout(allowlist: NetworkAllowlist, timeout: Duration) -> Self {
        Self::with_config(allowlist, timeout, DEFAULT_MAX_RESPONSE_BYTES)
    }

    /// Create a client with full configuration.
    ///
    /// # Arguments
    ///
    /// * `allowlist` - URL patterns to allow
    /// * `timeout` - Request timeout duration
    /// * `max_response_bytes` - Maximum response body size (prevents memory exhaustion)
    pub fn with_config(
        allowlist: NetworkAllowlist,
        timeout: Duration,
        max_response_bytes: usize,
    ) -> Self {
        Self {
            #[cfg(not(target_family = "wasm"))]
            client: Arc::new(OnceLock::<BuiltClient>::new()),
            #[cfg(not(target_family = "wasm"))]
            outside_client: Arc::new(OnceLock::<BuiltClient>::new()),
            scope: None,
            allowlist: Arc::new(allowlist),
            default_timeout: timeout,
            max_response_bytes,
            transport: None,
            #[cfg(feature = "bot-auth")]
            bot_auth: None,
            before_http: Arc::default(),
            after_http: Arc::default(),
        }
    }

    /// Set a custom HTTP transport that replaces the built-in reqwest path.
    ///
    /// The transport is called after the URL allowlist check, the SSRF
    /// precheck, `before_http` hooks, and bot-auth signing, so the security
    /// boundary stays in bashkit. See [`HttpTransport`] for the contract,
    /// including the SSRF responsibility of network-dialing transports.
    pub fn set_transport(&mut self, transport: Arc<dyn HttpTransport>) {
        self.transport = Some(transport);
    }

    /// Enable bot-auth request signing.
    ///
    /// When set, all outbound HTTP requests are transparently signed with
    /// Ed25519 per RFC 9421 / web-bot-auth profile. No CLI arguments needed.
    /// Signing failures are non-blocking — the request is sent unsigned.
    #[cfg(feature = "bot-auth")]
    pub fn set_bot_auth(&mut self, config: super::bot_auth::BotAuthConfig) {
        self.bot_auth = Some(Arc::new(config));
    }

    /// Produce bot-auth signing headers for the given request.
    /// Non-blocking: signing failures return an empty vec (request sent unsigned).
    #[cfg(feature = "bot-auth")]
    fn bot_auth_headers(&self, method: Method, url: &str) -> Vec<(String, String)> {
        let Some(ref bot_auth) = self.bot_auth else {
            return Vec::new();
        };
        let Ok(parsed) = url::Url::parse(url) else {
            return Vec::new();
        };
        match bot_auth.sign_request(method.as_str(), parsed.as_str()) {
            Ok(headers) => {
                let mut result = vec![
                    ("signature".to_string(), headers.signature),
                    ("signature-input".to_string(), headers.signature_input),
                ];
                if let Some(fqdn) = headers.signature_agent {
                    result.push(("signature-agent".to_string(), fqdn));
                }
                result
            }
            Err(_e) => {
                // Non-blocking: signing failure must not prevent the request
                Vec::new()
            }
        }
    }

    /// Set `before_http` interceptor hooks.
    ///
    /// Hooks fire before each HTTP request (after allowlist check).
    /// They can inspect, modify, or cancel the request.
    pub fn set_before_http(
        &mut self,
        hooks: Vec<crate::hooks::Interceptor<crate::hooks::HttpRequestEvent>>,
    ) {
        self.before_http = hooks.into();
    }

    /// Set `after_http` interceptor hooks.
    ///
    /// Hooks fire after each HTTP response is received.
    /// They can inspect or modify the response metadata.
    pub fn set_after_http(
        &mut self,
        hooks: Vec<crate::hooks::Interceptor<crate::hooks::HttpResponseEvent>>,
    ) {
        self.after_http = hooks.into();
    }

    /// Fire `before_http` hooks. Returns the (possibly modified) event,
    /// or `None` if a hook cancelled the request.
    fn fire_before_http(
        &self,
        event: crate::hooks::HttpRequestEvent,
    ) -> Option<crate::hooks::HttpRequestEvent> {
        if self.before_http.is_empty() {
            return Some(event);
        }
        let mut current = event;
        for hook in self.before_http.iter() {
            match hook(current) {
                crate::hooks::HookAction::Continue(e) => current = e,
                crate::hooks::HookAction::Cancel(_) => return None,
            }
        }
        Some(current)
    }

    /// Fire `after_http` hooks (observational).
    fn fire_after_http(&self, event: crate::hooks::HttpResponseEvent) {
        if self.after_http.is_empty() {
            return;
        }
        let mut current = event;
        for hook in self.after_http.iter() {
            match hook(current) {
                crate::hooks::HookAction::Continue(e) => current = e,
                crate::hooks::HookAction::Cancel(_) => return,
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn client(&self) -> Result<&Client> {
        let block_private = self.allowlist.is_blocking_private_ips();
        let client = self
            .client
            .get_or_build(self.default_timeout, block_private);
        client
            .as_ref()
            .map_err(|err| Error::Internal(format!("failed to build HTTP client: {err}")))
    }

    /// Make a GET request.
    pub async fn get(&self, url: &str) -> Result<Response> {
        self.request(Method::Get, url, None).await
    }

    /// Make a POST request with optional body.
    pub async fn post(&self, url: &str, body: Option<&[u8]>) -> Result<Response> {
        self.request(Method::Post, url, body).await
    }

    /// Make a PUT request with optional body.
    pub async fn put(&self, url: &str, body: Option<&[u8]>) -> Result<Response> {
        self.request(Method::Put, url, body).await
    }

    /// Make a DELETE request.
    pub async fn delete(&self, url: &str) -> Result<Response> {
        self.request(Method::Delete, url, None).await
    }

    /// Make an HTTP request.
    pub async fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<Response> {
        self.request_with_headers(method, url, body, &[]).await
    }

    fn check_allowlist(&self, url: &str) -> Result<()> {
        match self.allowlist.check(url) {
            UrlMatch::Allowed => Ok(()),
            UrlMatch::Blocked { reason } => {
                Err(Error::Network(format!("access denied: {}", reason)))
            }
            UrlMatch::Invalid { reason } => Err(Error::Network(format!("invalid URL: {}", reason))),
        }
    }

    /// Validate a URL against the same allowlist and private-IP policy used before requests.
    pub(crate) async fn validate_url(&self, url: &str) -> Result<()> {
        self.enforce_url_security(url).await.map(|_| ())
    }

    /// Enforce the allowlist and SSRF policy, returning the addresses the
    /// precheck resolved and validated (resolve-then-check). Empty when no
    /// resolution happened. Forwarded to custom transports as
    /// `pinned_addrs` so host boundaries can close the rebind TOCTOU window.
    ///
    /// This runs before the hooks, which may still rewrite the URL, so it does
    /// not ask an injected transport for addresses. `admit` does, for the
    /// final URL, with [`Self::enforce_final_url_security`].
    pub(crate) async fn enforce_url_security(&self, url: &str) -> Result<Vec<IpAddr>> {
        self.check_allowlist(url)?;
        if self.allowlist.is_blocking_private_ips() {
            return self.check_private_ip(url).await;
        }
        Ok(Vec::new())
    }

    /// [`Self::enforce_url_security`] for the URL that is about to be sent.
    ///
    /// THREAT[TM-NET-023]: the decision about private addresses is made here
    /// for every transport. One that resolves names itself only reports the
    /// addresses, and where nobody can resolve them the request is denied.
    async fn enforce_final_url_security(&self, url: &str) -> Result<Vec<IpAddr>> {
        self.check_allowlist(url)?;
        if !self.allowlist.is_blocking_private_ips() {
            return Ok(Vec::new());
        }
        if let Some(transport) = &self.transport
            && let Ok(parsed) = url::Url::parse(url)
            && let Some(url::Host::Domain(host)) = parsed.host()
        {
            let port = parsed.port_or_known_default().unwrap_or(80);
            match transport.resolve(host, port).await {
                Some(Ok(addrs)) if addrs.is_empty() => {
                    return Err(Error::Network(format!("could not resolve host: {host}")));
                }
                Some(Ok(addrs)) => return Self::refuse_private(host, addrs),
                Some(Err(e)) => return Err(Error::Network(e.to_string())),
                None if cfg!(target_family = "wasm") => {
                    return Err(Error::Network(format!(
                        "access denied: the addresses of {host} are unknown, so they can't be \
                         checked (SSRF protection); the transport needs HttpTransport::resolve"
                    )));
                }
                None => {}
            }
        }
        self.check_private_ip(url).await
    }

    fn refuse_private(host: &str, addrs: Vec<IpAddr>) -> Result<Vec<IpAddr>> {
        match addrs.iter().find(|ip| is_private_ip(ip)) {
            Some(ip) => Err(Error::Network(format!(
                "access denied: {host} resolves to private IP {ip} (SSRF protection)"
            ))),
            None => Ok(addrs),
        }
    }

    /// THREAT[TM-NET-002/004/023]: Pre-resolve DNS and block private IPs.
    ///
    /// Returns `Err` for malformed URLs and for URLs with no host
    /// component — the previous fail-open behaviour let those slip
    /// through to the connect path. DNS lookup *errors* still
    /// short-circuit to `Ok(())` (fail-open) because failing closed
    /// here breaks any caller that intentionally targets an unresolved
    /// hostname before a `before_http` hook rewrites or cancels the
    /// request. The primary mitigation for the rebind / fail-open
    /// window is the trait-level requirement on `HttpTransport` (see
    /// #1570) and the connect-time `PrivateIpFilteringResolver` on the
    /// default reqwest path. Direct-IP and successful-resolution paths
    /// remain fail-closed.
    pub(crate) async fn check_private_ip(&self, url: &str) -> Result<Vec<IpAddr>> {
        let parsed = url::Url::parse(url)
            .map_err(|e| Error::Network(format!("invalid URL for SSRF precheck: {e}")))?;
        let Some(host_val) = parsed.host() else {
            return Err(Error::Network(
                "access denied: URL has no host (SSRF protection)".to_string(),
            ));
        };
        let literal_ip = match host_val {
            url::Host::Ipv4(v4) => Some(IpAddr::V4(v4)),
            url::Host::Ipv6(v6) => Some(IpAddr::V6(v6)),
            url::Host::Domain(_) => None,
        };
        if let Some(ip) = literal_ip {
            if is_private_ip(&ip) {
                return Err(Error::Network(format!(
                    "access denied: {} is a private IP (SSRF protection)",
                    ip
                )));
            }
            return Ok(vec![ip]);
        }
        // No resolver on wasm. `enforce_final_url_security` denies the request.
        #[cfg(target_family = "wasm")]
        return Ok(Vec::new());
        #[cfg(not(target_family = "wasm"))]
        {
            let host = parsed.host_str().expect("domain host has str");
            let port = parsed
                .port()
                .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
            let addr = format!("{}:{}", host, port);
            let Ok(addrs) = tokio::net::lookup_host(&addr).await else {
                // DNS lookup failed — fall through with no pinned addresses.
                // See the function-level doc for why this stays fail-open.
                return Ok(Vec::new());
            };
            Self::refuse_private(host, addrs.map(|a| a.ip()).collect())
        }
    }

    /// Parse and canonicalize a URL for outbound HTTP dispatch.
    ///
    /// THREAT[TM-NET-034]: Rejects raw backslashes in the authority and strips
    /// URL fragments before forwarding to custom `HttpTransport` or `reqwest`,
    /// closing WHATWG-vs-RFC-3986 parser differentials.
    fn canonicalize_dispatch_url(raw_url: &str) -> Result<String> {
        if super::allowlist::has_authority_backslash(raw_url) {
            return Err(Error::Network(
                "invalid URL: backslash in authority is not allowed".to_string(),
            ));
        }
        let parsed =
            url::Url::parse(raw_url).map_err(|e| Error::Network(format!("invalid URL: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(Error::Network(format!(
                "access denied: scheme '{}' is not allowed",
                parsed.scheme()
            )));
        }
        Ok(parsed.to_string())
    }

    /// Make an HTTP request with custom headers.
    ///
    /// # Security
    ///
    /// - URL is validated against the allowlist before making the request
    /// - Response body is limited to `max_response_bytes` to prevent memory exhaustion
    /// - Redirects are not automatically followed (to prevent allowlist bypass)
    pub async fn request_with_headers(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
    ) -> Result<Response> {
        // Single request pipeline: allowlist, SSRF precheck, hooks, signing,
        // and transport dispatch all live in `request_with_timeouts`.
        self.request_with_timeouts(method, url, body, headers, None, None)
            .await
    }

    /// Read response body with size limit enforcement.
    ///
    /// This streams the response to avoid allocating memory for oversized responses.
    #[cfg(not(target_family = "wasm"))]
    async fn read_body_with_limit(&self, response: reqwest::Response) -> Result<Vec<u8>> {
        use futures_util::StreamExt;

        // The caller has already rejected Content-Length above the response
        // cap. Reserve a bounded prefix to reduce growth and spare capacity.
        // A large advertised length alone must not force a large allocation.
        let capacity = response
            .content_length()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n <= self.max_response_bytes)
            .unwrap_or(0)
            .min(1 << 20);
        let mut body = Vec::with_capacity(capacity);
        let mut stream = response.bytes_stream();

        while let Some(chunk_result) = stream.next().await {
            let chunk = chunk_result
                .map_err(|e| Error::network_sanitized("failed to read response chunk", &e))?;

            // Check if adding this chunk would exceed the limit
            if body.len() + chunk.len() > self.max_response_bytes {
                return Err(Error::Network(format!(
                    "response too large: exceeded {} bytes limit",
                    self.max_response_bytes
                )));
            }

            body.extend_from_slice(&chunk);
        }

        Ok(body)
    }

    /// Make a HEAD request to get headers without body.
    pub async fn head(&self, url: &str) -> Result<Response> {
        self.request(Method::Head, url, None).await
    }

    /// The time limit of a request that sets none.
    #[cfg(feature = "interop")]
    pub(crate) fn default_timeout(&self) -> Duration {
        self.default_timeout
    }

    /// Get the maximum response size in bytes.
    pub fn max_response_bytes(&self) -> usize {
        self.max_response_bytes
    }

    /// Make an HTTP request with custom headers and per-request timeout.
    ///
    /// The timeout applies to this request only and is clamped to 1..=600 s.
    /// If timeout_secs is None, uses the default client timeout.
    ///
    /// # Arguments
    ///
    /// * `method` - HTTP method
    /// * `url` - Request URL
    /// * `body` - Optional request body
    /// * `headers` - Custom headers
    /// * `timeout_secs` - Overall request timeout in seconds (curl --max-time)
    ///
    /// # Security
    ///
    /// - URL is validated against the allowlist before making the request
    /// - Response body is limited to `max_response_bytes` to prevent memory exhaustion
    /// - Redirects are not automatically followed (to prevent allowlist bypass)
    pub async fn request_with_timeout(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
        timeout_secs: Option<u64>,
    ) -> Result<Response> {
        self.request_with_timeouts(method, url, body, headers, timeout_secs, None)
            .await
    }

    /// Make an HTTP request with custom headers and separate connect/request timeouts.
    ///
    /// Both apply to this request only and are clamped to 1..=600 s. A connect
    /// timeout creates a temporary client.
    ///
    /// # Arguments
    ///
    /// * `method` - HTTP method
    /// * `url` - Request URL
    /// * `body` - Optional request body
    /// * `headers` - Custom headers
    /// * `timeout_secs` - Overall request timeout in seconds (curl --max-time)
    /// * `connect_timeout_secs` - Connection timeout in seconds (curl --connect-timeout)
    ///
    /// # Security
    ///
    /// - URL is validated against the allowlist before making the request
    /// - Response body is limited to `max_response_bytes` to prevent memory exhaustion
    /// - Redirects are not automatically followed (to prevent allowlist bypass)
    pub async fn request_with_timeouts(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
        timeout_secs: Option<u64>,
        connect_timeout_secs: Option<u64>,
    ) -> Result<Response> {
        // Clamp timeout values to safe range [MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS]
        let clamp_timeout =
            |secs: u64| Duration::from_secs(secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS));
        self.request_within(
            method,
            url,
            body,
            headers,
            timeout_secs.map(clamp_timeout),
            connect_timeout_secs.map(clamp_timeout),
        )
        .await
    }

    /// [`Self::request_with_timeouts`] with exact durations. The caller bounds
    /// them; `None` uses the client defaults.
    pub(crate) async fn request_within(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
        timeout: Option<Duration>,
        connect_timeout: Option<Duration>,
    ) -> Result<Response> {
        let request = self.dispatch(method, url, body, headers, timeout, connect_timeout);
        match &self.scope {
            Some(scope) => scope
                .run(request)
                .await
                .map_err(|err| Error::Network(err.to_string()))?,
            None => request.await,
        }
    }

    /// Every policy step before a request leaves: allowlist, SSRF precheck,
    /// header rules, `before_http` hooks (credential injection) and signing.
    async fn admit(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Admitted> {
        // Check allowlist + private IP policy BEFORE making any network request.
        self.enforce_url_security(url).await?;
        let initial_url = Self::canonicalize_dispatch_url(url)?;

        // THREAT[TM-NET-031]: drop caller-set Host/framing/proxy headers
        // before hooks run, so injected credentials only ever travel to the
        // allowlisted host the URL names. Hooks (host-trusted) may still add
        // headers.
        // THREAT[TM-NET-035]: When bot-auth signing is active, also strip
        // caller-supplied Signature / Signature-Input / Signature-Agent headers
        // so scripts cannot spoof or collide with RFC 9421 signing headers.
        #[cfg(feature = "bot-auth")]
        let strip_bot_auth = self.bot_auth.is_some();
        #[cfg(not(feature = "bot-auth"))]
        let strip_bot_auth = false;
        let caller_headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(name, _)| {
                !super::is_host_owned_header(name)
                    && !(strip_bot_auth
                        && (name.eq_ignore_ascii_case("signature")
                            || name.eq_ignore_ascii_case("signature-input")
                            || name.eq_ignore_ascii_case("signature-agent")))
            })
            .cloned()
            .collect();
        let headers: &[(String, String)] = &caller_headers;

        // Validate the remaining caller headers before hooks can add credentials.
        for (name, value) in headers {
            validate_header(name, value)?;
        }

        self.check_scope()?;
        // Fire before_http hooks — may modify URL/headers or cancel the request
        let (url, headers) = if !self.before_http.is_empty() {
            let event = crate::hooks::HttpRequestEvent {
                method: method.as_str().to_string(),
                url: initial_url,
                headers: headers.to_vec(),
            };
            match self.fire_before_http(event) {
                Some(modified) => (
                    std::borrow::Cow::Owned(modified.url),
                    std::borrow::Cow::Owned(modified.headers),
                ),
                None => {
                    return Err(Error::Network("cancelled by before_http hook".to_string()));
                }
            }
        } else {
            (
                std::borrow::Cow::Owned(initial_url),
                std::borrow::Cow::Borrowed(headers),
            )
        };
        let headers = headers.into_owned();
        // Re-check security and canonicalize after hooks in case URL was rewritten.
        // The canonical URL is forwarded to signing, custom transports, and reqwest.
        let pinned_addrs = self.enforce_final_url_security(&url).await?;
        let canonical_url = Self::canonicalize_dispatch_url(&url)?;

        self.check_scope()?;
        // Compute bot-auth signing headers (transparent, non-blocking)
        #[cfg(feature = "bot-auth")]
        let signing_headers = self.bot_auth_headers(method, &canonical_url);
        #[cfg(not(feature = "bot-auth"))]
        let signing_headers: Vec<(String, String)> = Vec::new();

        // Hooks can replace headers, so validate the final headers as well.
        for (name, value) in headers.iter().chain(&signing_headers) {
            validate_header(name, value)?;
        }

        Ok(Admitted {
            url: canonical_url,
            headers,
            signing_headers,
            pinned_addrs,
        })
    }

    async fn dispatch(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
        timeout: Option<Duration>,
        connect_timeout: Option<Duration>,
    ) -> Result<Response> {
        let Admitted {
            url,
            headers,
            signing_headers,
            pinned_addrs,
        } = self.admit(method, url, headers).await?;
        let (url, headers) = (url.as_str(), headers.as_slice());

        let request_timeout = timeout.unwrap_or(self.default_timeout);

        // Delegate to the custom transport if set. Policy has already run:
        // allowlist, SSRF precheck, hooks (credential injection), signing.
        if let Some(transport) = &self.transport {
            let mut all_headers: Vec<(String, String)> = headers.to_vec();
            all_headers.extend(signing_headers);
            let transport_request = HttpTransportRequest {
                method,
                url: url.to_string(),
                headers: all_headers,
                body: body.map(|b| b.to_vec()),
                timeout: request_timeout,
                connect_timeout,
                pinned_addrs,
                max_response_bytes: self.max_response_bytes,
            };
            // The deadline is enforced here regardless of whether the
            // transport honors `timeout` itself.
            self.check_scope()?;
            let response =
                crate::time_compat::timeout(request_timeout, transport.execute(transport_request))
                    .await
                    .map_err(|_| Error::Network("operation timed out".to_string()))?
                    .map_err(|e| Error::Network(e.to_string()))?;
            // Transports are asked to stop at max_response_bytes; enforce
            // the cap here anyway so a misbehaving transport cannot hand an
            // oversized body to the script.
            if response.body.len() > self.max_response_bytes {
                return Err(Error::Network(format!(
                    "response too large: {} bytes (max: {} bytes)",
                    response.body.len(),
                    self.max_response_bytes
                )));
            }
            self.check_scope()?;
            self.fire_after_http(crate::hooks::HttpResponseEvent {
                url: url.to_string(),
                status: response.status,
                headers: response.headers.clone(),
            });
            return Ok(response);
        }

        #[cfg(target_family = "wasm")]
        return Err(Error::Network(
            "no HTTP transport configured: wasm builds need BashBuilder::http_transport"
                .to_string(),
        ));
        #[cfg(not(target_family = "wasm"))]
        self.send_with_reqwest(
            method,
            url,
            body,
            headers,
            &signing_headers,
            request_timeout,
            connect_timeout,
        )
        .await
    }

    /// A POST whose reply body is read as it arrives, after the same policy
    /// steps as every other request. `timeout` bounds the wait for the reply's
    /// headers only: the caller ends the body by dropping it.
    #[cfg(feature = "mcpfs")]
    pub(crate) async fn post_streaming(
        &self,
        url: &str,
        body: &[u8],
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<HttpStreamingResponse> {
        let send = async {
            let Admitted {
                url,
                mut headers,
                signing_headers,
                pinned_addrs,
            } = self.admit(Method::Post, url, headers).await?;
            headers.extend(signing_headers);
            self.check_scope()?;
            let response = if let Some(transport) = &self.transport {
                transport
                    .execute_streaming(HttpTransportRequest {
                        method: Method::Post,
                        url: url.clone(),
                        headers,
                        body: Some(body.to_vec()),
                        timeout,
                        connect_timeout: None,
                        pinned_addrs,
                        max_response_bytes: self.max_response_bytes,
                    })
                    .await
                    .map_err(|e| Error::Network(e.to_string()))?
            } else {
                self.open_stream_with_reqwest(&url, body, &headers).await?
            };
            self.check_scope()?;
            self.fire_after_http(crate::hooks::HttpResponseEvent {
                url,
                status: response.status,
                headers: response.headers.clone(),
            });
            Ok(response)
        };
        crate::time_compat::timeout(timeout, send)
            .await
            .map_err(|_| Error::Network("operation timed out".to_string()))?
    }

    /// Whether [`Self::post_streaming`] can work: an injected transport has to
    /// support it, and wasm has no transport of its own.
    #[cfg(feature = "mcpfs")]
    pub(crate) fn can_stream(&self) -> bool {
        match &self.transport {
            Some(transport) => transport.supports_streaming(),
            None => cfg!(not(target_family = "wasm")),
        }
    }

    #[cfg(all(feature = "mcpfs", target_family = "wasm"))]
    async fn open_stream_with_reqwest(
        &self,
        _url: &str,
        _body: &[u8],
        _headers: &[(String, String)],
    ) -> Result<HttpStreamingResponse> {
        Err(Error::Network(
            "no HTTP transport configured: wasm builds need BashBuilder::http_transport"
                .to_string(),
        ))
    }

    #[cfg(all(feature = "mcpfs", not(target_family = "wasm")))]
    async fn open_stream_with_reqwest(
        &self,
        url: &str,
        body: &[u8],
        headers: &[(String, String)],
    ) -> Result<HttpStreamingResponse> {
        use futures_util::StreamExt;
        // The pooled client's own timeout covers the body; a stream has none.
        const NO_TIMEOUT: Duration = Duration::from_secs(365 * 24 * 60 * 60);
        let mut request = self.client()?.post(url).timeout(NO_TIMEOUT);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request
            .body(body.to_vec())
            .send()
            .await
            .map_err(|e| Error::network_sanitized("request failed", &e))?;
        Ok(HttpStreamingResponse {
            status: response.status().as_u16(),
            headers: response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect(),
            body: Box::pin(response.bytes_stream().map(|chunk| {
                chunk.map(|bytes| bytes.to_vec()).map_err(|e| {
                    HttpTransportError::Transport(
                        Error::network_sanitized("connection lost", &e).to_string(),
                    )
                })
            })),
        })
    }

    /// The built-in transport, after every policy step in
    /// [`Self::request_within`] has run.
    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    async fn send_with_reqwest(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(String, String)],
        signing_headers: &[(String, String)],
        request_timeout: Duration,
        connect_timeout: Option<Duration>,
    ) -> Result<Response> {
        // The overall timeout is set per request on the pooled client; only a
        // connect timeout needs a client of its own.
        let client = if let Some(connect_timeout) = connect_timeout {
            build_client(
                request_timeout,
                Some(connect_timeout),
                self.allowlist.is_blocking_private_ips(),
            )
            .map_err(|e| Error::network_sanitized("failed to create client", &e))?
        } else {
            self.client()?.clone()
        };

        // Build request
        let mut request = client
            .request(method.as_reqwest(), url)
            .timeout(request_timeout);

        // Add custom headers
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }

        // Add bot-auth signing headers
        for (name, value) in signing_headers {
            request = request.header(name.as_str(), value.as_str());
        }

        if let Some(body_data) = body {
            request = request.body(body_data.to_vec());
        }

        // Send request
        self.check_scope()?;
        let response = request.send().await.map_err(|e| {
            // Check if this was a timeout error
            if e.is_timeout() {
                Error::Network("operation timed out".to_string())
            } else {
                Error::network_sanitized("request failed", &e)
            }
        })?;

        // Extract response data
        let status = response.status().as_u16();
        let resp_headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();

        // Fire after_http hooks
        self.check_scope()?;
        self.fire_after_http(crate::hooks::HttpResponseEvent {
            url: url.to_string(),
            status,
            headers: resp_headers.clone(),
        });

        // Check Content-Length header to fail fast on large responses
        if let Some(content_length) = response.content_length()
            && usize::try_from(content_length).unwrap_or(usize::MAX) > self.max_response_bytes
        {
            return Err(Error::Network(format!(
                "response too large: {} bytes (max: {} bytes)",
                content_length, self.max_response_bytes
            )));
        }

        // Read body with size limit enforcement
        let body = self.read_body_with_limit(response).await?;

        Ok(Response {
            status,
            headers: resp_headers,
            body,
        })
    }
}

/// Install the selected rustls crypto provider as the process-wide default.
///
/// We pair reqwest's `rustls-no-provider` feature with an explicit provider
/// install so the backend is bashkit's choice, not a transitive one. The
/// backend comes from the `aws-lc-rs` (default) / `ring` features;
/// `aws-lc-rs` wins when both are enabled, so feature unification can neither
/// leave two providers racing for the default slot nor downgrade the key
/// exchange.
///
/// THREAT[TM-NET-040]: `aws-lc-rs` offers the hybrid X25519MLKEM768 key
/// exchange first, so recorded traffic stays closed to a later break of
/// elliptic curves. `ring` has no post-quantum key exchange, which is why
/// rustls deprecated its provider; it stays as an opt-in for toolchains that
/// cannot build aws-lc-sys, and the deprecation is allowed for that case.
///
/// Idempotent: safe to call from multiple call sites and across crates.
/// `install_default` errors if a provider is already installed (e.g. set by
/// the embedder); we treat that as success because *some* provider is now
/// active, which is all rustls needs. An embedder's provider therefore also
/// decides the key exchange.
#[cfg(not(target_family = "wasm"))]
pub(super) fn install_default_crypto_provider() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        #[cfg(feature = "aws-lc-rs")]
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        #[cfg(all(feature = "ring", not(feature = "aws-lc-rs")))]
        #[allow(deprecated)] // no PQ key exchange: see the note above
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn build_client(
    timeout: Duration,
    connect_timeout: Option<Duration>,
    block_private_ips: bool,
) -> std::result::Result<Client, String> {
    install_default_crypto_provider();
    let builder = || {
        let mut builder = Client::builder()
            .timeout(timeout)
            .connect_timeout(connect_timeout.unwrap_or(Duration::from_secs(10)))
            .user_agent("bashkit/0.1.2")
            // Disable automatic redirects to prevent allowlist bypass via redirect
            // Scripts can follow redirects manually if needed
            .redirect(reqwest::redirect::Policy::none())
            // Disable automatic decompression to prevent zip bomb attacks
            // and match real curl behavior (which requires --compressed flag)
            // With decompression enabled, a 10KB gzip could expand to 10GB
            .no_gzip()
            .no_brotli()
            .no_deflate()
            // THREAT[TM-NET-033]: Ignore host proxy env vars (HTTP_PROXY, HTTPS_PROXY, ALL_PROXY)
            // to prevent sandboxed HTTP traffic from being redirected through a host proxy
            .no_proxy();

        // THREAT[TM-NET-002 TOCTOU]: install a DNS resolver that filters private IPs
        // at connect time, so DNS rebinding cannot slip a private address past the
        // pre-resolve check.
        if block_private_ips {
            builder = builder.dns_resolver(Arc::new(PrivateIpFilteringResolver));
        }
        builder
    };

    #[cfg(all(
        unix,
        not(target_family = "wasm"),
        not(target_vendor = "apple"),
        not(target_os = "android")
    ))]
    return super::bundled_roots::build(
        super::bundled_roots::configured_store(),
        |roots| match roots {
            None => builder().build(),
            Some(roots) => builder().tls_certs_only(roots).build(),
        },
    );
    #[cfg(not(all(
        unix,
        not(target_family = "wasm"),
        not(target_vendor = "apple"),
        not(target_os = "android")
    )))]
    builder().build().map_err(|e| error_with_causes(&e))
}

/// reqwest prints only "builder error"; the reason is in its source chain.
#[cfg(not(target_family = "wasm"))]
pub(super) fn error_with_causes(err: &dyn std::error::Error) -> String {
    let mut message = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration as StdDuration;
    use tokio::time::sleep;

    #[cfg(any(not(feature = "mcpfs"), target_family = "wasm"))]
    use super::super::transport::HttpTransportError;
    use std::sync::Mutex;

    struct StaticTransport {
        response: Response,
    }

    #[async_trait::async_trait]
    impl HttpTransport for StaticTransport {
        async fn execute(
            &self,
            _request: HttpTransportRequest,
        ) -> std::result::Result<Response, HttpTransportError> {
            Ok(Response {
                status: self.response.status,
                headers: self.response.headers.clone(),
                body: self.response.body.clone(),
            })
        }
    }

    struct SlowTransport {
        delay: StdDuration,
    }

    #[async_trait::async_trait]
    impl HttpTransport for SlowTransport {
        async fn execute(
            &self,
            _request: HttpTransportRequest,
        ) -> std::result::Result<Response, HttpTransportError> {
            sleep(self.delay).await;
            Ok(Response {
                status: 200,
                headers: vec![],
                body: b"ok".to_vec(),
            })
        }
    }

    /// Records the full transport request it receives and returns 200 OK.
    #[derive(Default)]
    struct CapturingTransport {
        seen: Mutex<Vec<HttpTransportRequest>>,
    }

    #[async_trait::async_trait]
    impl HttpTransport for CapturingTransport {
        async fn execute(
            &self,
            request: HttpTransportRequest,
        ) -> std::result::Result<Response, HttpTransportError> {
            self.seen.lock().unwrap().push(request);
            Ok(Response {
                status: 200,
                headers: vec![],
                body: b"ok".to_vec(),
            })
        }
    }

    #[test]
    fn validates_http_header_syntax() {
        assert!(validate_header("X-Example", "ordinary value: café").is_ok());
        assert!(validate_header("X-Example", "").is_ok());
        assert!(validate_header("X-Example", "one\ttwo").is_ok());

        for name in ["", "X Example", "X:Example", "X-É"] {
            assert!(validate_header(name, "value").is_err());
        }
        for value in ["\r", "\n", "\0", "\x7f"] {
            assert!(validate_header("X-Example", value).is_err());
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn header_syntax_matches_reqwest() {
        use reqwest::header::{HeaderName, HeaderValue};
        let samples = (0..0x80u8)
            .map(|b| format!("x{}", b as char))
            .chain(["café".to_string(), "日本".to_string()]);
        for s in samples {
            assert_eq!(
                validate_header(&s, "v").is_ok(),
                HeaderName::from_bytes(s.as_bytes()).is_ok(),
                "name {s:?}"
            );
            assert_eq!(
                validate_header("x", &s).is_ok(),
                HeaderValue::from_bytes(s.as_bytes()).is_ok(),
                "value {s:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_blocked_by_empty_allowlist() {
        let client = HttpClient::new(NetworkAllowlist::new());
        assert!(client.client.get().is_none());

        let result = client.get("https://example.com").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
        assert!(client.client.get().is_none());
    }

    #[test]
    fn test_default_client_initializes_on_first_use() {
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        assert!(client.client.get().is_none());

        client.client().expect("client");

        assert!(client.client.get().is_some());
    }

    #[tokio::test]
    async fn test_blocked_by_allowlist() {
        let allowlist = NetworkAllowlist::new().allow("https://allowed.com");
        let client = HttpClient::new(allowlist);

        let result = client.get("https://blocked.com").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn test_request_with_timeout_blocked_by_allowlist() {
        let client = HttpClient::new(NetworkAllowlist::new());

        let result = client
            .request_with_timeout(Method::Get, "https://example.com", None, &[], Some(5))
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn test_request_with_timeout_none_uses_default() {
        let allowlist = NetworkAllowlist::new().allow("https://blocked.com");
        let client = HttpClient::new(allowlist);

        // Should use default client (not blocked by allowlist here, but blocked.com not actually accessible)
        // This just verifies the code path with None timeout works
        let result = client
            .request_with_timeout(Method::Get, "https://blocked.example.com", None, &[], None)
            .await;
        // Should fail with access denied (not in allowlist)
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn test_request_with_timeout_validates_url() {
        let allowlist = NetworkAllowlist::new().allow("https://allowed.com");
        let client = HttpClient::new(allowlist);

        // Test with invalid URL
        let result = client
            .request_with_timeout(Method::Get, "not-a-url", None, &[], Some(10))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_request_with_timeouts_both_params() {
        let client = HttpClient::new(NetworkAllowlist::new());

        // Both timeouts specified - should still check allowlist first
        let result = client
            .request_with_timeouts(
                Method::Get,
                "https://example.com",
                None,
                &[],
                Some(30),
                Some(10),
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn test_request_with_timeouts_connect_only() {
        let client = HttpClient::new(NetworkAllowlist::new());

        // Only connect timeout specified
        let result = client
            .request_with_timeouts(Method::Get, "https://example.com", None, &[], None, Some(5))
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[test]
    fn test_u64_to_usize_no_truncation() {
        // On 64-bit: fits fine. On 32-bit: saturates to usize::MAX rather than truncating.
        let large: u64 = 5_368_709_120; // 5GB
        let result = usize::try_from(large).unwrap_or(usize::MAX);
        // Should never silently become a smaller value
        assert!(result >= large.min(usize::MAX as u64) as usize);
    }

    #[test]
    fn test_build_client_uses_no_proxy() {
        // Verify build_client succeeds — the .no_proxy() call ensures
        // host HTTP_PROXY/HTTPS_PROXY env vars are ignored (TM-NET-033).
        let client = build_client(Duration::from_secs(30), None, true);
        assert!(client.is_ok(), "build_client should succeed with no_proxy");
    }

    #[test]
    fn test_build_client_installs_crypto_provider() {
        // Regression: with reqwest's `rustls-no-provider` feature, rustls panics
        // on first TLS handshake unless a default crypto provider is installed.
        // build_client must install the selected provider via the `Once` guard
        // so every code path (default client + per-request timeout client) is
        // safe.
        let _ = build_client(Duration::from_secs(30), None, true);
        // A provider is now installed process-wide. `install_default` returns
        // Err on the second call — that's our invariant: the first install
        // succeeded.
        #[cfg(feature = "aws-lc-rs")]
        let second_install = rustls::crypto::aws_lc_rs::default_provider().install_default();
        #[cfg(all(feature = "ring", not(feature = "aws-lc-rs")))]
        #[allow(deprecated)] // ring's provider: see install_default_crypto_provider
        let second_install = rustls::crypto::ring::default_provider().install_default();
        assert!(
            second_install.is_err(),
            "build_client must install a default crypto provider before \
             returning, otherwise the first HTTPS request panics"
        );
    }

    /// The key exchange groups in a TLS ClientHello: those it supports, and
    /// those it already sends a key share for.
    #[cfg(feature = "aws-lc-rs")]
    fn client_hello_groups(hello: &[u8]) -> (Vec<u16>, Vec<u16>) {
        let u16_at = |i: usize| u16::from_be_bytes([hello[i], hello[i + 1]]);
        // Record header, handshake header, version, random.
        let mut i = 5 + 4 + 2 + 32;
        i += 1 + hello[i] as usize; // session id
        i += 2 + u16_at(i) as usize; // cipher suites
        i += 1 + hello[i] as usize; // compression methods
        i += 2; // length of all extensions
        let (mut supported, mut shares) = (Vec::new(), Vec::new());
        while i + 4 <= hello.len() {
            let (kind, start) = (u16_at(i), i + 4);
            let end = start + u16_at(i + 2) as usize;
            match kind {
                // supported_groups
                10 => supported = (start + 2..end).step_by(2).map(u16_at).collect(),
                // key_share
                51 => {
                    let mut at = start + 2;
                    while at < end {
                        shares.push(u16_at(at));
                        at += 4 + u16_at(at + 2) as usize;
                    }
                }
                _ => {}
            }
            i = end;
        }
        (supported, shares)
    }

    #[cfg(feature = "aws-lc-rs")]
    #[tokio::test]
    async fn threat_https_offers_post_quantum_key_exchange_first() {
        // THREAT[TM-NET-040]: read what the client really sends. With `ring`
        // on as well (as under --all-features) this must hold too.
        use tokio::io::AsyncReadExt;
        const X25519MLKEM768: u16 = 0x11ec;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let client = build_client(Duration::from_secs(10), None, false).unwrap();
        let request = tokio::spawn(async move { client.get(url).send().await });

        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = vec![0; 5];
        stream.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello[0], 22, "a TLS handshake record");
        let len = u16::from_be_bytes([hello[3], hello[4]]) as usize;
        hello.resize(5 + len, 0);
        stream.read_exact(&mut hello[5..]).await.unwrap();
        drop(stream);
        assert!(request.await.unwrap().is_err());

        let (supported, shares) = client_hello_groups(&hello);
        assert_eq!(supported.first(), Some(&X25519MLKEM768), "{supported:x?}");
        assert!(shares.contains(&X25519MLKEM768), "{shares:x?}");
    }

    #[test]
    fn test_install_default_crypto_provider_is_idempotent() {
        // Multiple invocations must not panic; the `Once` guard ensures only
        // the first call attempts an install.
        install_default_crypto_provider();
        install_default_crypto_provider();
        install_default_crypto_provider();
    }

    #[tokio::test]
    async fn test_private_ip_filtering_resolver_rejects_loopback() {
        // THREAT[TM-NET-002]: regression for DNS-rebinding TOCTOU. The pre-resolve
        // check is best-effort and is now backed by a connection-time resolver
        // that refuses to dial private/reserved IPs even when DNS answers
        // change between the security check and `send()`.
        //
        // `localhost` always resolves to a loopback address (127.0.0.1 / ::1).
        // The filter must reject it, proving the policy is enforced on the path
        // reqwest actually uses to connect.
        let resolver = PrivateIpFilteringResolver;
        let name: Name = "localhost".parse().expect("valid DNS name");
        let result = resolver.resolve(name).await;
        assert!(
            result.is_err(),
            "localhost must be rejected by the private-IP-filtering resolver"
        );
        let err = result.err().unwrap().to_string();
        assert!(
            err.contains("private/reserved"),
            "error must mention SSRF protection, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_private_ip_filtering_resolver_filters_private_from_mixed() {
        // If a hostname resolved to a mix of public and private IPs, only the
        // public addresses must reach reqwest's connection logic. Simulate by
        // resolving a public-DNS name we don't actually depend on for the
        // network test — we just verify the filtering logic in isolation.
        //
        // We construct synthetic addresses to drive the filter directly,
        // because relying on third-party DNS in unit tests is flaky.
        use std::net::{IpAddr, Ipv4Addr};
        let public: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 0);
        let private: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 0);
        let metadata: SocketAddr =
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), 0);
        let mixed = vec![public, private, metadata];
        let kept: Vec<SocketAddr> = mixed
            .into_iter()
            .filter(|a| !is_private_ip(&a.ip()))
            .collect();
        assert_eq!(kept, vec![public]);
    }

    #[tokio::test]
    async fn test_default_client_rejects_loopback_via_resolver() {
        // End-to-end regression: build the same reqwest client the runtime uses
        // (private-IP filtering enabled) and try to dial a hostname that
        // resolves only to loopback. The resolver must short-circuit the
        // connection attempt with an SSRF-style error rather than dialing.
        let allowlist = NetworkAllowlist::new().allow("http://localhost");
        let client = HttpClient::new(allowlist);
        let result = client.get("http://localhost").await;
        assert!(
            result.is_err(),
            "request to a loopback hostname must be refused"
        );
        let msg = result.err().unwrap().to_string();
        assert!(
            msg.contains("private")
                || msg.contains("SSRF")
                || msg.contains("reserved")
                || msg.contains("access denied"),
            "expected SSRF-protection error, got: {msg}"
        );
    }

    #[tokio::test]
    async fn test_check_private_ip_fails_closed_on_invalid_url() {
        // Regression for #1570 (TM-NET-023): malformed URLs previously
        // returned Ok(()) from the precheck. The fail-closed contract is
        // exercised directly against `check_private_ip` to avoid relying
        // on the allowlist's parser short-circuiting first.
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        let result = client.check_private_ip("definitely::not::a::url").await;
        assert!(result.is_err(), "malformed URL must trip the SSRF precheck");
        let msg = result.err().unwrap().to_string();
        assert!(
            msg.contains("invalid URL") || msg.contains("SSRF"),
            "expected SSRF-precheck error, got: {msg}"
        );
    }

    #[tokio::test]
    async fn test_check_private_ip_fails_closed_on_no_host() {
        // Regression for #1570: URLs without a host component used to slip
        // through. Now they are rejected.
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        let result = client.check_private_ip("file:///etc/passwd").await;
        assert!(result.is_err(), "host-less URL must trip the precheck");
        let msg = result.err().unwrap().to_string();
        assert!(
            msg.contains("no host") || msg.contains("SSRF"),
            "expected SSRF-precheck error, got: {msg}"
        );
    }

    #[tokio::test]
    async fn test_check_private_ip_blocks_literal_private_ip() {
        // Direct IP form: no DNS, deterministic — the existing direct-IP
        // branch must still reject 10.0.0.1.
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        let result = client.check_private_ip("http://10.0.0.1/").await;
        assert!(result.is_err());
        let msg = result.err().unwrap().to_string();
        assert!(
            msg.contains("private IP") || msg.contains("SSRF"),
            "expected SSRF-protection error, got: {msg}"
        );
    }

    #[tokio::test]
    async fn test_check_private_ip_blocks_metadata_via_v4_mapped_v6() {
        // Belt-and-braces with TM-NET-022 (#1569): IPv4-mapped IPv6 form of
        // AWS metadata must also fail closed.
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        let result = client
            .check_private_ip("http://[::ffff:169.254.169.254]/")
            .await;
        assert!(result.is_err());
        let msg = result.err().unwrap().to_string();
        assert!(
            msg.contains("private IP") || msg.contains("SSRF"),
            "expected SSRF-protection error, got: {msg}"
        );
    }

    #[tokio::test]
    async fn test_custom_transport_enforces_max_response_bytes() {
        let mut client =
            HttpClient::with_config(NetworkAllowlist::allow_all(), Duration::from_secs(30), 4);
        client.set_transport(Arc::new(StaticTransport {
            response: Response {
                status: 200,
                headers: vec![],
                body: b"too-large".to_vec(),
            },
        }));

        let result = client.get("https://example.com").await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("response too large")
        );
    }

    #[tokio::test]
    async fn test_before_http_hook_cannot_bypass_allowlist_request_with_headers() {
        let allowlist = NetworkAllowlist::new().allow("https://allowed.com");
        let mut client = HttpClient::new(allowlist);
        client.set_transport(Arc::new(StaticTransport {
            response: Response {
                status: 200,
                headers: vec![],
                body: b"ok".to_vec(),
            },
        }));
        client.set_before_http(vec![Box::new(|mut event| {
            event.url = "https://blocked.com".to_string();
            crate::hooks::HookAction::Continue(event)
        })]);

        let result = client
            .request_with_headers(Method::Get, "https://allowed.com", None, &[])
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn test_before_http_hook_cannot_bypass_allowlist_request_with_timeouts() {
        let allowlist = NetworkAllowlist::new().allow("https://allowed.com");
        let mut client = HttpClient::new(allowlist);
        client.set_transport(Arc::new(StaticTransport {
            response: Response {
                status: 200,
                headers: vec![],
                body: b"ok".to_vec(),
            },
        }));
        client.set_before_http(vec![Box::new(|mut event| {
            event.url = "https://blocked.com".to_string();
            crate::hooks::HookAction::Continue(event)
        })]);

        let result = client
            .request_with_timeouts(Method::Get, "https://allowed.com", None, &[], Some(5), None)
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("access denied"));
    }

    #[tokio::test]
    async fn scoped_http_revocation_cancels_pending_transport() {
        let scope = crate::execution_capability::ExecutionScope::new();
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(Arc::new(SlowTransport {
            delay: StdDuration::from_secs(30),
        }));
        let scoped = client.scoped(scope.clone());
        let request = scoped.get("https://93.184.216.34/");
        tokio::pin!(request);
        assert!(futures_util::poll!(&mut request).is_pending());
        scope.revoke(0);
        let err = tokio::time::timeout(StdDuration::from_secs(1), request)
            .await
            .expect("revocation must wake pending I/O")
            .unwrap_err();
        assert!(err.to_string().contains("execution capability revoked"));
    }

    #[tokio::test]
    async fn test_custom_transport_enforces_request_timeout() {
        let mut client = HttpClient::with_config(
            NetworkAllowlist::allow_all(),
            Duration::from_secs(30),
            DEFAULT_MAX_RESPONSE_BYTES,
        );
        client.set_transport(Arc::new(SlowTransport {
            delay: StdDuration::from_millis(1200),
        }));

        let result = client
            .request_with_timeouts(Method::Get, "https://example.com", None, &[], Some(1), None)
            .await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("operation timed out")
        );
    }

    #[tokio::test]
    async fn test_transport_receives_pinned_addrs_for_ip_literal() {
        // An IP-literal host skips DNS but must still pin the validated
        // address so host boundaries can enforce resolve-then-check.
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(transport.clone());

        client.get("http://93.184.216.34/data").await.unwrap();

        let seen = transport.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].pinned_addrs,
            vec!["93.184.216.34".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(seen[0].url, "http://93.184.216.34/data");
        assert_eq!(seen[0].method, Method::Get);
    }

    /// Reports fixed addresses for every name and counts what it sends.
    struct ResolvingTransport {
        answer: std::result::Result<Vec<IpAddr>, HttpTransportError>,
        asked: Mutex<Vec<(String, u16)>>,
        sent: Mutex<Vec<Vec<IpAddr>>>,
    }

    #[async_trait::async_trait]
    impl HttpTransport for ResolvingTransport {
        async fn execute(
            &self,
            request: HttpTransportRequest,
        ) -> std::result::Result<Response, HttpTransportError> {
            self.sent.lock().unwrap().push(request.pinned_addrs);
            Ok(Response {
                status: 200,
                headers: vec![],
                body: vec![],
            })
        }

        async fn resolve(
            &self,
            host: &str,
            port: u16,
        ) -> Option<std::result::Result<Vec<IpAddr>, HttpTransportError>> {
            self.asked.lock().unwrap().push((host.to_string(), port));
            Some(self.answer.clone())
        }
    }

    // THREAT[TM-NET-023]: a transport only reports addresses; bashkit decides.
    #[tokio::test]
    async fn addresses_from_the_transport_are_checked() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let denied = "access denied: api.invalid resolves to private IP";
        for (answer, error) in [
            (Ok(vec![ip("93.184.216.34")]), None),
            (Ok(vec![ip("10.0.0.1")]), Some(denied)),
            (Ok(vec![ip("93.184.216.34"), ip("::1")]), Some(denied)),
            (Ok(vec![]), Some("could not resolve host: api.invalid")),
            (
                Err(HttpTransportError::Transport("no DNS".into())),
                Some("no DNS"),
            ),
        ] {
            let transport = Arc::new(ResolvingTransport {
                answer: answer.clone(),
                asked: Mutex::default(),
                sent: Mutex::default(),
            });
            let mut client = HttpClient::new(NetworkAllowlist::allow_all());
            client.set_transport(transport.clone());
            let got = client.get("https://api.invalid/x").await;
            let asked = transport.asked.lock().unwrap().clone();
            assert_eq!(asked, [("api.invalid".to_string(), 443)]);
            let sent = transport.sent.lock().unwrap().clone();
            match error {
                None => {
                    got.unwrap();
                    assert_eq!(sent, [answer.unwrap()]);
                }
                Some(error) => {
                    let got = got.unwrap_err().to_string();
                    assert!(got.contains(error), "{got}");
                    assert!(sent.is_empty());
                }
            }
        }
    }

    // The final URL counts, and an opt-out of the check asks for nothing.
    #[tokio::test]
    async fn the_transport_resolves_only_the_final_host() {
        let private = || {
            Arc::new(ResolvingTransport {
                answer: Ok(vec!["10.0.0.1".parse().unwrap()]),
                asked: Mutex::default(),
                sent: Mutex::default(),
            })
        };
        let transport = private();
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(transport.clone());
        client.set_before_http(vec![Box::new(|mut e| {
            e.url = "http://rewritten.invalid:8080/".into();
            crate::hooks::HookAction::Continue(e)
        })]);
        assert!(client.get("http://alias.invalid/").await.is_err());
        let asked = transport.asked.lock().unwrap().clone();
        assert_eq!(asked, [("rewritten.invalid".to_string(), 8080)]);

        let transport = private();
        let mut client = HttpClient::new(NetworkAllowlist::allow_all().block_private_ips(false));
        client.set_transport(transport.clone());
        client.get("http://api.invalid/").await.unwrap();
        assert!(transport.asked.lock().unwrap().is_empty());
    }

    // THREAT[TM-NET-031]: caller Host/framing/proxy headers never reach the
    // transport, so injected credentials go only to the URL's host.
    #[tokio::test]
    async fn test_caller_host_owned_headers_are_dropped() {
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(transport.clone());

        let headers: Vec<(String, String)> = [
            ("Host", "internal.example.com"),
            (" host", "x"),
            ("Proxy-Authorization", "Basic eA=="),
            ("Transfer-Encoding", "chunked"),
            ("Content-Length", "0"),
            ("X-Keep", "1"),
        ]
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
        client
            .request_with_timeouts(
                Method::Get,
                "http://93.184.216.34/",
                None,
                &headers,
                None,
                None,
            )
            .await
            .unwrap();

        let seen = transport.seen.lock().unwrap();
        let names: Vec<&str> = seen[0].headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["X-Keep"]);
    }

    #[tokio::test]
    async fn test_transport_receives_timeouts_and_response_cap() {
        let transport = Arc::new(CapturingTransport::default());
        let mut client =
            HttpClient::with_config(NetworkAllowlist::allow_all(), Duration::from_secs(30), 4096);
        client.set_transport(transport.clone());

        client
            .request_with_timeouts(
                Method::Post,
                "http://93.184.216.34/submit",
                Some(b"payload"),
                &[("X-Test".to_string(), "1".to_string())],
                Some(20),
                Some(5),
            )
            .await
            .unwrap();

        let seen = transport.seen.lock().unwrap();
        let request = &seen[0];
        assert_eq!(request.timeout, Duration::from_secs(20));
        assert_eq!(request.connect_timeout, Some(Duration::from_secs(5)));
        assert_eq!(request.max_response_bytes, 4096);
        assert_eq!(request.body.as_deref(), Some(b"payload".as_slice()));
        assert!(
            request
                .headers
                .iter()
                .any(|(name, value)| name == "X-Test" && value == "1")
        );
    }

    #[tokio::test]
    async fn test_transport_default_timeout_forwarded_when_unspecified() {
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::with_timeout(
            NetworkAllowlist::allow_all(),
            Duration::from_secs(7), // custom client-wide default
        );
        client.set_transport(transport.clone());

        client.get("http://93.184.216.34/").await.unwrap();

        let seen = transport.seen.lock().unwrap();
        assert_eq!(seen[0].timeout, Duration::from_secs(7));
        assert_eq!(seen[0].connect_timeout, None);
    }

    #[tokio::test]
    async fn test_transport_denied_error_maps_to_access_denied_message() {
        struct DenyingTransport;
        #[async_trait::async_trait]
        impl HttpTransport for DenyingTransport {
            async fn execute(
                &self,
                request: HttpTransportRequest,
            ) -> std::result::Result<Response, HttpTransportError> {
                Err(HttpTransportError::Denied(format!(
                    "host policy blocked {}",
                    request.url
                )))
            }
        }

        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(Arc::new(DenyingTransport));

        let error = client.get("http://93.184.216.34/").await.unwrap_err();
        let msg = error.to_string();
        // The "access denied" prefix drives curl exit code 7.
        assert!(msg.contains("access denied"), "got: {msg}");
        assert!(msg.contains("host policy blocked"), "got: {msg}");
    }

    #[cfg(feature = "bot-auth")]
    #[tokio::test]
    async fn test_transport_receives_bot_auth_signing_headers() {
        // Signing must keep working when traffic is routed through a custom
        // transport: headers are computed in bashkit and merged before
        // dispatch, exactly like the built-in reqwest path.
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(transport.clone());
        client.set_bot_auth(
            super::super::bot_auth::BotAuthConfig::from_seed([7u8; 32])
                .with_agent_fqdn("bot.example.com"),
        );

        client.get("http://93.184.216.34/signed").await.unwrap();

        let seen = transport.seen.lock().unwrap();
        let headers = &seen[0].headers;
        for expected in ["signature", "signature-input", "signature-agent"] {
            assert!(
                headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(expected)),
                "missing {expected} header, got: {:?}",
                headers.iter().map(|(name, _)| name).collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn test_custom_transport_receives_canonical_url_and_rejects_backslash() {
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::new(NetworkAllowlist::new().allow("https://api.example.com"));
        client.set_transport(transport.clone());

        // Backslash in authority must be rejected before transport dispatch.
        let err = client
            .get(r"https://api.example.com\@evil.com/secret")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("backslash"), "got: {err}");

        // Dot-segments must be canonicalized before transport dispatch.
        client
            .get("https://api.example.com/a/../v1/items#frag")
            .await
            .unwrap();
        let seen = transport.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].url, "https://api.example.com/v1/items#frag");
    }

    #[tokio::test]
    async fn test_check_private_ip_blocks_bracketed_ipv6_literals() {
        let client = HttpClient::new(NetworkAllowlist::allow_all());
        for url in [
            "http://[::1]/secret",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
        ] {
            let err = client.check_private_ip(url).await.unwrap_err();
            assert!(
                err.to_string().contains("private IP"),
                "expected private IP error for {url}, got: {err}"
            );
        }
    }

    #[cfg(feature = "bot-auth")]
    #[tokio::test]
    async fn test_bot_auth_strips_caller_signature_headers() {
        let transport = Arc::new(CapturingTransport::default());
        let mut client = HttpClient::new(NetworkAllowlist::allow_all());
        client.set_transport(transport.clone());
        client.set_bot_auth(
            super::super::bot_auth::BotAuthConfig::from_seed([7u8; 32])
                .with_agent_fqdn("bot.example.com"),
        );

        let spoofed = vec![
            ("Signature".to_string(), "sig=:spoofed:".to_string()),
            (
                "Signature-Input".to_string(),
                "sig=(\"spoofed\")".to_string(),
            ),
            (
                "Signature-Agent".to_string(),
                "evil.example.com".to_string(),
            ),
            ("X-Custom".to_string(), "keep".to_string()),
        ];
        client
            .request_with_headers(
                Method::Get,
                "http://93.184.216.34/signed#frag",
                None,
                &spoofed,
            )
            .await
            .unwrap();

        let seen = transport.seen.lock().unwrap();
        let headers = &seen[0].headers;
        assert_eq!(
            headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("signature"))
                .count(),
            1
        );
        assert_eq!(
            headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("signature-agent"))
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>(),
            vec!["bot.example.com"]
        );
        assert!(headers.iter().any(|(k, v)| k == "X-Custom" && v == "keep"));
    }

    // Note: Integration tests that actually make network requests
    // should be in a separate test file and marked with #[ignore]
    // to avoid network dependencies in unit tests.
}
