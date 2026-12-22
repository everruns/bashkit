//! Streamable HTTP MCP transport over the `Bash` instance's `HttpClient`.
//!
//! Decisions:
//! - Every request goes through [`HttpClient`]: allowlist, SSRF precheck,
//!   credential injection (`BashBuilder::credential`), bot-auth signing,
//!   `before_http`/`after_http` hooks and the host `HttpTransport`. No second
//!   HTTP or TLS stack, and no token ever passes through the sandbox.
//! - Replies are buffered (`HttpTransport` is buffered). That covers JSON and
//!   request-scoped SSE replies, which end with the response. The standalone
//!   GET notification stream (resource subscriptions, `list_changed`) is not
//!   opened; TTLs and remounting cover freshness, as with mcpfs's fallback.
//! - A lost session is not re-initialized transparently: replaying a
//!   side-effecting tool call is worse than failing it (mcpfs sets rmcp's
//!   `reinit_on_expired_session = false` for the same reason).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::client::{McpClient, McpError, PROTOCOL_VERSION};
use crate::network::{HttpClient, MAX_TIMEOUT_SECS, Method};

const SESSION_HEADER: &str = "mcp-session-id";
/// How long `notifications/cancelled` may delay reporting a timed-out request.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) struct HttpMcpClient {
    url: String,
    http: Option<Arc<HttpClient>>,
    session: Mutex<Option<String>>,
    protocol: Mutex<Option<String>>,
    next_id: AtomicU64,
}

impl HttpMcpClient {
    pub(crate) fn new(url: String, http: Option<Arc<HttpClient>>) -> Self {
        Self {
            url,
            http,
            session: Mutex::new(None),
            protocol: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ];
        if let Some(id) = self
            .session
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            headers.push(("Mcp-Session-Id".to_string(), id));
        }
        if let Some(version) = self
            .protocol
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            headers.push(("MCP-Protocol-Version".to_string(), version));
        }
        headers
    }

    // THREAT[TM-MCP-005] THREAT[TM-MCP-008]: every request goes through this
    // Bash's HttpClient: allowlist, credential injection, hooks. No own socket.
    async fn post(
        &self,
        message: &Value,
        timeout: Option<Duration>,
    ) -> Result<crate::network::Response, McpError> {
        let http = self
            .http
            .as_ref()
            .ok_or_else(|| McpError::Transport("network access not configured".into()))?;
        let body = serde_json::to_vec(message).map_err(|e| McpError::Transport(e.to_string()))?;
        let response = http
            .request_within(
                Method::Post,
                &self.url,
                Some(&body),
                &self.headers(),
                timeout,
                None,
            )
            .await
            .map_err(|e| McpError::Transport(e.to_string()))?;
        if !(200..300).contains(&response.status) {
            let detail = if response.status == 401 || response.status == 403 {
                "authentication required"
            } else {
                "HTTP error"
            };
            return Err(McpError::Transport(format!(
                "{detail}: status {}",
                response.status
            )));
        }
        Ok(response)
    }

    /// One JSON-RPC exchange. `timeout: None` uses the `HttpClient` default.
    async fn exchange(
        &self,
        id: u64,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, McpError> {
        let response = self
            .post(
                &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
                timeout,
            )
            .await?;
        if method == "initialize"
            && let Some(session) = header(&response, SESSION_HEADER)
        {
            *self.session.lock().unwrap_or_else(|p| p.into_inner()) = Some(session.to_string());
        }
        // Server requests and notifications on the stream are ignored: the
        // client advertises no capabilities a server could ask it to use.
        let reply = messages(&response)?
            .into_iter()
            .find(|message| {
                message.get("id") == Some(&json!(id)) && message.get("method").is_none()
            })
            .ok_or_else(|| McpError::Transport(format!("no reply to {method}")))?;
        if let Some(error) = reply.get("error") {
            return Err(McpError::Rpc {
                code: error["code"].as_i64().unwrap_or(0),
                message: error["message"].as_str().unwrap_or_default().to_string(),
                data: error.get("data").cloned(),
            });
        }
        let result = reply
            .get("result")
            .cloned()
            .ok_or_else(|| McpError::Transport(format!("no result in reply to {method}")))?;
        if method == "initialize" {
            let version = result["protocolVersion"]
                .as_str()
                .unwrap_or(PROTOCOL_VERSION)
                .to_string();
            *self.protocol.lock().unwrap_or_else(|p| p.into_inner()) = Some(version);
        }
        Ok(result)
    }
}

fn header<'a>(response: &'a crate::network::Response, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// The JSON-RPC messages in a reply body: one JSON value (object or batch),
/// or the `data:` payloads of an event stream.
fn messages(response: &crate::network::Response) -> Result<Vec<Value>, McpError> {
    let malformed = |e: serde_json::Error| McpError::Transport(format!("invalid MCP reply: {e}"));
    let is_sse = header(response, "content-type")
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
    let mut out = Vec::new();
    if is_sse {
        let text = String::from_utf8_lossy(&response.body);
        let mut data = String::new();
        for line in text.lines().chain(std::iter::once("")) {
            if line.is_empty() {
                if !data.is_empty() {
                    out.push(serde_json::from_str(&data).map_err(malformed)?);
                    data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            }
        }
    } else if !response.body.is_empty() {
        match serde_json::from_slice(&response.body).map_err(malformed)? {
            Value::Array(batch) => out.extend(batch),
            one => out.push(one),
        }
    }
    Ok(out)
}

#[async_trait]
impl McpClient for HttpMcpClient {
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.exchange(id, method, params, None).await
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let timeout = timeout.min(Duration::from_secs(MAX_TIMEOUT_SECS));
        // The HTTP client's own timeout must not fire first: it reports a
        // transport error, and its default is shorter than a long tool call.
        let exchange = self.exchange(id, method, params, Some(timeout + CANCEL_TIMEOUT));
        if let Ok(result) = crate::time_compat::timeout(timeout, exchange).await {
            return result;
        }
        // Closing the connection does not cancel an MCP request, so say so:
        // a slow tool would otherwise finish after the script saw an error.
        // Best effort; the request has failed either way.
        let _ = crate::time_compat::timeout(
            CANCEL_TIMEOUT,
            self.notify(
                "notifications/cancelled",
                json!({"requestId": id, "reason": "request timed out"}),
            ),
        )
        .await;
        Err(McpError::Timeout)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        self.post(
            &json!({"jsonrpc": "2.0", "method": method, "params": params}),
            None,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(content_type: &str, body: &str) -> crate::network::Response {
        crate::network::Response {
            status: 200,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn event_stream_replies_are_decoded_per_event() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\ndata: \"result\":{}}\n\n";
        let parsed = messages(&response("text/event-stream", body)).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["id"], 3);
    }

    #[test]
    fn json_batches_are_flattened_and_garbage_is_rejected() {
        let parsed = messages(&response("application/json", "[{\"id\":1},{\"id\":2}]")).unwrap();
        assert_eq!(parsed.len(), 2);
        assert!(messages(&response("application/json", "{oops")).is_err());
    }
}
