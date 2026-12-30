//! Calls into Java through the `bashkit_java` host imports.

use std::sync::Arc;

use bashkit::{HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest};

use crate::policy::Http;
use crate::wire::{Reader, Writer};

#[link(wasm_import_module = "bashkit_java")]
unsafe extern "C" {
    #[link_name = "http"]
    fn host_http(ptr: *const u8, len: u32) -> u64;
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

/// Checks each request against the grants, then sends it through Java.
pub struct JavaHttp(pub Arc<Http>);

#[async_trait::async_trait]
impl HttpTransport for JavaHttp {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let private = self
            .0
            .check(request.method.as_str(), &request.url)
            .map_err(HttpTransportError::Denied)?;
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
            failure => {
                let message = r.str().map_err(malformed)?;
                Err(match failure {
                    "denied" => HttpTransportError::Denied(message),
                    "timeout" => HttpTransportError::Timeout,
                    "too_large" => HttpTransportError::TooLarge(message),
                    "transport" => HttpTransportError::Transport(message),
                    other => HttpTransportError::Transport(format!("{other}: {message}")),
                })
            }
        }
    }
}
