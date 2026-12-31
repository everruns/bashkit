//! `ctx.http`: bashkit's own HTTP client for JS command callbacks.
//!
//! THREAT[TM-NET-039]: a callback that uses `fetch` skips the `network`
//! allowlist. This client is the shell's: allowlist, private-IP check,
//! credential injection, hooks and response limit apply as to `curl`, and it
//! stops working when the execution ends.

use super::*;
use bashkit::{HttpClient, HttpMethod};
use napi::bindgen_prelude::{PromiseRaw, Uint8Array};

/// Handed to JS as an External. Requests run on Node's own tokio runtime.
#[derive(Clone)]
pub struct JsHttpClient(Arc<HttpClient>);

/// The External of `client`, or `null` for a shell without network.
pub(super) fn handle(client: Option<&Arc<HttpClient>>) -> Option<External<JsHttpClient>> {
    client.map(|client| External::new(JsHttpClient(Arc::new(client.for_other_runtime()))))
}

#[napi(object)]
pub struct NativeHttpResponse {
    pub status: u16,
    pub headers: Vec<Vec<String>>,
    pub body: Uint8Array,
}

#[napi(js_name = "__httpRequest", skip_typescript)]
pub fn http_request<'env>(
    env: &'env Env,
    client: &External<JsHttpClient>,
    method: String,
    url: String,
    headers: Vec<Vec<String>>,
    body: Option<Uint8Array>,
) -> napi::Result<PromiseRaw<'env, NativeHttpResponse>> {
    let client = client.0.clone();
    let method = HttpMethod::from_name(&method)
        .ok_or_else(|| napi::Error::from_reason(format!("unsupported HTTP method '{method}'")))?;
    let headers: Vec<(String, String)> = headers
        .into_iter()
        .filter_map(|pair| <[String; 2]>::try_from(pair).ok())
        .map(|[name, value]| (name, value))
        .collect();
    // Snapshot mutable JS bytes before returning the Promise.
    let body = body.map(|body| body.to_vec());
    env.spawn_future(async move {
        let response = client
            .request_with_headers(method, &url, body.as_deref(), &headers)
            .await
            .map_err(|e| match e {
                bashkit::Error::Network(message) => napi::Error::from_reason(message),
                other => napi::Error::from_reason(other.to_string()),
            })?;
        Ok(NativeHttpResponse {
            status: response.status,
            headers: response
                .headers
                .into_iter()
                .map(|(name, value)| vec![name, value])
                .collect(),
            body: response.body.into(),
        })
    })
}
