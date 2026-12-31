//! Calls into the host through the `bashkit_wasi` host imports.

use std::net::IpAddr;
use std::sync::Arc;

use bashkit::{HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest};

use crate::policy::Http;
use crate::wire::{Reader, Writer};

#[link(wasm_import_module = "bashkit_wasi")]
unsafe extern "C" {
    #[link_name = "http"]
    fn host_http(ptr: *const u8, len: u32) -> u64;
    #[link_name = "resolve"]
    fn host_resolve(ptr: *const u8, len: u32) -> u64;
    #[link_name = "hook"]
    fn host_hook(ptr: *const u8, len: u32) -> u64;
    #[link_name = "command"]
    fn host_command(ptr: *const u8, len: u32) -> u64;
}

/// See `commands.rs` for the requests.
pub fn command(request: Writer) -> Vec<u8> {
    call(host_command, request)
}

pub fn hook(request: Writer) -> Vec<u8> {
    call(host_hook, request)
}

/// The host answers with a buffer it got from `bashkit_alloc`; this takes ownership of it.
fn call(f: unsafe extern "C" fn(*const u8, u32) -> u64, request: Writer) -> Vec<u8> {
    let packed = unsafe { f(request.0.as_ptr(), request.0.len() as u32) };
    let (ptr, len) = ((packed >> 32) as usize as *mut u8, packed as u32 as usize);
    unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) }.into_vec()
}

/// The error that the host names with `kind`, followed by its message.
fn failure(kind: &str, r: &mut Reader) -> HttpTransportError {
    match (kind, r.str()) {
        (_, Err(e)) => HttpTransportError::Transport(e),
        ("denied", Ok(message)) => HttpTransportError::Denied(message),
        ("timeout", _) => HttpTransportError::Timeout,
        ("too_large", Ok(message)) => HttpTransportError::TooLarge(message),
        ("transport", Ok(message)) => HttpTransportError::Transport(message),
        (other, Ok(message)) => HttpTransportError::Transport(format!("{other}: {message}")),
    }
}

/// The addresses of a host name. The host only looks them up, the caller checks them.
fn resolve(host: &str, port: u16) -> Result<Vec<IpAddr>, HttpTransportError> {
    let mut w = Writer::default();
    w.str(host).u32(port.into());
    let reply = call(host_resolve, w);
    let mut r = Reader::new(&reply);
    let status = r.str().map_err(HttpTransportError::Transport)?;
    if status != "ok" {
        return Err(failure(&status, &mut r));
    }
    let count = r.u32().map_err(HttpTransportError::Transport)?;
    (0..count)
        .map(|_| {
            let raw = r.bytes()?;
            if let Ok(v4) = <[u8; 4]>::try_from(raw.as_slice()) {
                Ok(v4.into())
            } else if let Ok(v6) = <[u8; 16]>::try_from(raw.as_slice()) {
                Ok(v6.into())
            } else {
                Err(format!("an address of {} bytes", raw.len()))
            }
        })
        .collect::<Result<_, String>>()
        .map_err(HttpTransportError::Transport)
}

/// Checks each request against the grants, then sends it through the host.
pub struct HostHttp(pub Arc<Http>);

impl HostHttp {
    /// The addresses to connect to. Bashkit has checked them, unless some
    /// grant lets private IPs through: its switch is for the whole shell.
    /// THREAT[TM-NET-023]: the grant of this request decides then.
    fn addresses(
        &self,
        request: &HttpTransportRequest,
        private: bool,
    ) -> Result<Vec<IpAddr>, HttpTransportError> {
        if private || !request.pinned_addrs.is_empty() {
            return Ok(request.pinned_addrs.clone());
        }
        let Some((host, port)) = domain(&request.url) else {
            return Ok(Vec::new()); // a literal, which `Http::check` has seen
        };
        let addresses = resolve(&host, port)?;
        if addresses.is_empty() {
            return Err(HttpTransportError::Transport(format!(
                "could not resolve host: {host}"
            )));
        }
        match addresses.iter().find(|ip| bashkit::is_private_ip(ip)) {
            Some(ip) => Err(HttpTransportError::Denied(format!(
                "{host} resolves to private IP {ip} (SSRF protection)"
            ))),
            None => Ok(addresses),
        }
    }
}

/// The host name and port of a URL, `None` for an IP literal.
fn domain(url: &str) -> Option<(String, u16)> {
    let url = url::Url::parse(url).ok()?;
    match url.host()? {
        url::Host::Domain(host) => Some((host.to_string(), url.port_or_known_default()?)),
        _ => None,
    }
}

#[async_trait::async_trait]
impl HttpTransport for HostHttp {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let private = self
            .0
            .check(request.method.as_str(), &request.url)
            .map_err(HttpTransportError::Denied)?;
        let addresses = self.addresses(&request, private)?;
        let mut w = Writer::default();
        w.str(request.method.as_str()).str(&request.url);
        w.u32(request.headers.len() as u32);
        for (name, value) in &request.headers {
            w.str(name).str(value);
        }
        match &request.body {
            Some(body) => w.bool(true).bytes(body),
            None => w.bool(false),
        };
        w.u64(request.timeout.as_millis() as u64);
        w.u64(request.connect_timeout.map_or(0, |t| t.as_millis() as u64));
        w.u64(request.max_response_bytes as u64);
        w.bool(private);
        w.u32(addresses.len() as u32);
        for address in &addresses {
            match address {
                IpAddr::V4(ip) => w.bytes(&ip.octets()),
                IpAddr::V6(ip) => w.bytes(&ip.octets()),
            };
        }

        let response = call(host_http, w);
        let mut r = Reader::new(&response);
        let malformed = |e: String| HttpTransportError::Transport(e);
        match r.str().map_err(malformed)?.as_str() {
            "ok" => {
                let status = u16::try_from(r.u32().map_err(malformed)?)
                    .map_err(|_| malformed("status out of range".to_string()))?;
                let count = r.u32().map_err(malformed)?;
                let mut headers = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    headers.push((r.str().map_err(malformed)?, r.str().map_err(malformed)?));
                }
                let body = r.bytes().map_err(malformed)?;
                Ok(HttpResponse {
                    status,
                    headers,
                    body,
                })
            }
            kind => Err(failure(kind, &mut r)),
        }
    }

    async fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> Option<Result<Vec<IpAddr>, HttpTransportError>> {
        // With a `*.domain` grant bashkit's allowlist lets every host through.
        // THREAT[TM-NET-023]: a lookup alone already tells the host's DNS
        // server something, so only granted names are looked up.
        if !self.0.grants_host(host, port) {
            return Some(Err(HttpTransportError::Denied(format!(
                "URL not in allowlist: {host}"
            ))));
        }
        Some(resolve(host, port))
    }
}
