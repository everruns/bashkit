//! Streamable HTTP MCP transport over the `Bash` instance's `HttpClient`.
//!
//! Decisions:
//! - Every request goes through [`HttpClient`]: allowlist, SSRF precheck,
//!   credential injection (`BashBuilder::credential`), bot-auth signing,
//!   `before_http`/`after_http` hooks and the host `HttpTransport`. No second
//!   HTTP or TLS stack, and no token ever passes through the sandbox.
//! - Replies are buffered. That covers JSON and request-scoped SSE replies,
//!   which end with the response. Only `events/stream` is read as it arrives
//!   ([`HttpClient::post_streaming`]). The standalone GET notification stream
//!   (resource subscriptions, `list_changed`) is not opened; TTLs and
//!   remounting cover freshness, as with mcpfs's fallback.
//! - Two protocol revisions. Tools, resources and skills keep the 2025-11-25
//!   session that mcpfs uses. Events exist only in the stateless 2026-07-28
//!   revision, where every request carries its version and capabilities, so
//!   `initialize` also sends one `server/discover`, and `events/*` requests use
//!   that revision beside the session. A server that speaks only the new
//!   revision gets it for everything.
//! - A lost session is not re-initialized transparently: replaying a
//!   side-effecting tool call is worse than failing it (mcpfs sets rmcp's
//!   `reinit_on_expired_session = false` for the same reason).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use futures_util::StreamExt;

use super::client::{McpClient, McpError, McpNotifications, PROTOCOL_VERSION, handshake};
use super::discovery::REQUEST_TIMEOUT;
use super::events::EXTENSION as EVENTS;
use super::routing::{self, HeaderFields};
use crate::network::{HttpClient, MAX_TIMEOUT_SECS, Method};

/// The stateless protocol revision, needed for events.
const STATELESS_VERSION: &str = "2026-07-28";

const SESSION_HEADER: &str = "mcp-session-id";
/// How long `notifications/cancelled` may delay reporting a timed-out request.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) struct HttpMcpClient {
    url: String,
    http: Option<Arc<HttpClient>>,
    session: Mutex<Option<String>>,
    protocol: Mutex<Option<String>>,
    next_id: AtomicU64,
    /// The server speaks only [`STATELESS_VERSION`].
    stateless: AtomicBool,
    /// Arguments to repeat as headers, by list method and entry name. Only
    /// entries that have some.
    marked: Mutex<HashMap<(&'static str, String), HeaderFields>>,
}

impl HttpMcpClient {
    pub(crate) fn new(url: String, http: Option<Arc<HttpClient>>) -> Self {
        Self {
            url,
            http,
            session: Mutex::new(None),
            protocol: Mutex::new(None),
            next_id: AtomicU64::new(1),
            stateless: AtomicBool::new(false),
            marked: Mutex::default(),
        }
    }

    fn is_stateless(&self, method: &str) -> bool {
        self.stateless.load(Ordering::Relaxed)
            || method == "server/discover"
            || method.starts_with("events/")
    }

    /// The JSON-RPC message for a request and its HTTP headers.
    fn encode(&self, id: u64, method: &str, mut params: Value) -> (Value, Vec<(String, String)>) {
        let mut headers = content_headers();
        if self.is_stateless(method) {
            headers.push(("MCP-Protocol-Version".into(), STATELESS_VERSION.into()));
            headers.push(("Mcp-Method".into(), method.into()));
            let name = match method {
                "resources/read" => &params["uri"],
                _ => &params["name"],
            };
            if let Some(name) = name.as_str() {
                headers.push(("Mcp-Name".into(), routing::encode(name)));
                let list = match method {
                    "tools/call" => "tools/list",
                    _ => "events/list",
                };
                let marked = self.marked.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(fields) = marked.get(&(list, name.to_string())) {
                    headers.extend(routing::argument_headers(fields, &params["arguments"]));
                }
            }
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": STATELESS_VERSION,
                "io.modelcontextprotocol/clientInfo":
                    {"name": "bashkit-mcpfs", "version": env!("CARGO_PKG_VERSION")},
                // Events only: servers cannot ask the sandbox to act (TM-MCP-007).
                "io.modelcontextprotocol/clientCapabilities": {"extensions": {EVENTS: {}}},
            });
        } else {
            self.session_headers(&mut headers);
        }
        (
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            headers,
        )
    }

    fn session_headers(&self, headers: &mut Vec<(String, String)>) {
        for (name, slot) in [
            ("Mcp-Session-Id", &self.session),
            ("MCP-Protocol-Version", &self.protocol),
        ] {
            if let Some(value) = slot.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                headers.push((name.to_string(), value));
            }
        }
    }

    // THREAT[TM-MCP-005] THREAT[TM-MCP-008]: every request goes through this
    // Bash's HttpClient: allowlist, credential injection, hooks. No own socket.
    fn http(&self) -> Result<&HttpClient, McpError> {
        self.http
            .as_deref()
            .ok_or_else(|| McpError::Transport("network access not configured".into()))
    }

    async fn post(
        &self,
        message: &Value,
        headers: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<crate::network::Response, McpError> {
        let body = serde_json::to_vec(message).map_err(|e| McpError::Transport(e.to_string()))?;
        self.http()?
            .request_within(Method::Post, &self.url, Some(&body), headers, timeout, None)
            .await
            .map_err(|e| McpError::Transport(e.to_string()))
    }

    /// One JSON-RPC exchange. `timeout: None` uses the `HttpClient` default.
    async fn exchange(
        &self,
        id: u64,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, McpError> {
        let first_page = params.get("cursor").is_none();
        let (message, headers) = self.encode(id, method, params);
        let response = self.post(&message, &headers, timeout).await?;
        check_status(&response, self.is_stateless(method))?;
        if method == "initialize"
            && let Some(session) = header(&response.headers, SESSION_HEADER)
        {
            *self.session.lock().unwrap_or_else(|p| p.into_inner()) = Some(session.to_string());
        }
        // Server requests and notifications on the stream are ignored: the
        // client advertises no capabilities a server could ask it to use.
        let mut result = messages(&response)?
            .into_iter()
            .find_map(|message| reply_to(id, message))
            .ok_or_else(|| McpError::Transport(format!("no reply to {method}")))??;
        if method == "initialize" {
            let version = result["protocolVersion"]
                .as_str()
                .unwrap_or(PROTOCOL_VERSION)
                .to_string();
            *self.protocol.lock().unwrap_or_else(|p| p.into_inner()) = Some(version);
        }
        if self.is_stateless(method) {
            self.note_marked(method, &mut result, first_page);
        }
        Ok(result)
    }

    /// Remember which arguments to repeat as headers, and drop entries whose
    /// marks are invalid: the specification does not let a client use them.
    fn note_marked(&self, method: &str, result: &mut Value, first_page: bool) {
        let (list, field) = match method {
            "tools/list" => ("tools/list", "tools"),
            "events/list" => ("events/list", "events"),
            _ => return,
        };
        let mut marked = self.marked.lock().unwrap_or_else(|p| p.into_inner());
        if first_page {
            marked.retain(|(known, _), _| *known != list);
        }
        let Some(entries) = result.get_mut(field).and_then(Value::as_array_mut) else {
            return;
        };
        entries.retain(|entry| {
            let Ok(fields) = routing::header_fields(&entry["inputSchema"]) else {
                return false;
            };
            if !fields.is_empty()
                && let Some(name) = entry["name"].as_str()
            {
                marked.insert((list, name.to_string()), fields);
            }
            true
        });
    }

    /// Capabilities of a server that speaks the stateless revision.
    async fn discover(&self) -> Option<Value> {
        // Most servers do not know this method. One that never answers must
        // not hold up the mount.
        let result = self
            .request_with_timeout("server/discover", json!({}), REQUEST_TIMEOUT)
            .await
            .ok()?;
        result["supportedVersions"]
            .as_array()?
            .iter()
            .any(|version| version == STATELESS_VERSION)
            .then_some(result)
    }
}

fn content_headers() -> Vec<(String, String)> {
    vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
    ]
}

fn status_error(status: u16) -> McpError {
    let detail = if status == 401 || status == 403 {
        "authentication required"
    } else {
        "HTTP error"
    };
    McpError::Transport(format!("{detail}: status {status}"))
}

/// The stateless revision reports JSON-RPC errors with an HTTP error status.
fn check_status(response: &crate::network::Response, stateless: bool) -> Result<(), McpError> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    if stateless
        && let Ok(message) = serde_json::from_slice::<Value>(&response.body)
        && let Some(error) = message.get("error").filter(|error| error["code"].is_i64())
    {
        return Err(rpc_error(error));
    }
    Err(status_error(response.status))
}

fn rpc_error(error: &Value) -> McpError {
    McpError::Rpc {
        code: error["code"].as_i64().unwrap_or(0),
        message: error["message"].as_str().unwrap_or_default().to_string(),
        data: error.get("data").cloned(),
    }
}

/// The outcome of request `id`, if `message` is the reply to it.
fn reply_to(id: u64, mut message: Value) -> Option<Result<Value, McpError>> {
    if message.get("id") != Some(&json!(id)) || message.get("method").is_some() {
        return None;
    }
    if let Some(error) = message.get("error") {
        return Some(Err(rpc_error(error)));
    }
    Some(match message.get_mut("result") {
        Some(result) => Ok(result.take()),
        None => Err(McpError::Transport("a reply without a result".into())),
    })
}

fn malformed(error: serde_json::Error) -> McpError {
    McpError::Transport(format!("invalid MCP reply: {error}"))
}

/// Splits an event stream into the `data:` payloads of its events.
struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    /// Bytes one event may hold.
    limit: usize,
}

impl SseDecoder {
    fn new(limit: usize) -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            limit,
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Value>, McpError> {
        let mut out = Vec::new();
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            // THREAT[TM-MCP-013]: a server cannot make one event grow forever.
            if self.line.len() + self.data.len() + part.len() > self.limit {
                return Err(McpError::Transport("server-sent event too large".into()));
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.end_line(&mut out)?;
            }
        }
        Ok(out)
    }

    fn end_line(&mut self, out: &mut Vec<Value>) -> Result<(), McpError> {
        let line = std::mem::take(&mut self.line);
        let line = line.strip_suffix(b"\n").unwrap_or(&line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            if !self.data.is_empty() {
                let data = std::mem::take(&mut self.data);
                out.push(serde_json::from_slice(&data).map_err(malformed)?);
            }
        } else if let Some(rest) = line.strip_prefix(b"data:") {
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data
                .extend_from_slice(rest.strip_prefix(b" ").unwrap_or(rest));
        }
        Ok(())
    }
}

fn is_event_stream(headers: &[(String, String)]) -> bool {
    header(headers, "content-type")
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// The JSON-RPC messages in a reply body: one JSON value (object or batch),
/// or the `data:` payloads of an event stream.
fn messages(response: &crate::network::Response) -> Result<Vec<Value>, McpError> {
    if is_event_stream(&response.headers) {
        // The body is already bounded.
        let mut decoder = SseDecoder::new(usize::MAX);
        let mut out = decoder.feed(&response.body)?;
        // The last event may lack its blank line.
        out.extend(decoder.feed(b"\n\n")?);
        return Ok(out);
    }
    if response.body.is_empty() {
        return Ok(Vec::new());
    }
    Ok(
        match serde_json::from_slice(&response.body).map_err(malformed)? {
            Value::Array(batch) => batch,
            one => vec![one],
        },
    )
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
        if self.is_stateless(method) {
            // Closing the connection cancelled it.
            return Err(McpError::Timeout);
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
        let mut headers = content_headers();
        self.session_headers(&mut headers);
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let response = self.post(&message, &headers, None).await?;
        check_status(&response, false)
    }

    async fn initialize(&self) -> Result<Value, McpError> {
        let (session, stateless) =
            futures_util::future::join(handshake(self), self.discover()).await;
        match (session, stateless) {
            (Ok(mut session), Some(stateless)) => {
                let events = &stateless["capabilities"]["extensions"][EVENTS];
                if !events.is_null()
                    && let Some(capabilities) = session["capabilities"].as_object_mut()
                    && let Some(extensions) = capabilities
                        .entry("extensions")
                        .or_insert_with(|| json!({}))
                        .as_object_mut()
                {
                    extensions.insert(EVENTS.into(), events.clone());
                }
                Ok(session)
            }
            (Err(_), Some(stateless)) => {
                self.stateless.store(true, Ordering::Relaxed);
                Ok(stateless)
            }
            (session, None) => session,
        }
    }

    fn supports_streaming(&self) -> bool {
        self.http.as_ref().is_some_and(|http| http.can_stream())
    }

    async fn request_streaming(
        &self,
        method: &str,
        params: Value,
        notifications: McpNotifications,
    ) -> Result<Value, McpError> {
        let transport = |e: String| McpError::Transport(e);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (message, headers) = self.encode(id, method, params);
        let body = serde_json::to_vec(&message).map_err(|e| transport(e.to_string()))?;
        let http = self.http()?;
        let limit = http.max_response_bytes();
        let timeout = Duration::from_secs(MAX_TIMEOUT_SECS);
        let mut response = http
            .post_streaming(&self.url, &body, &headers, timeout)
            .await
            .map_err(|e| transport(e.to_string()))?;
        let ok = (200..300).contains(&response.status);
        if !ok || !is_event_stream(&response.headers) {
            // A plain reply: the server refused the request.
            let mut body = Vec::new();
            while let Some(chunk) = response.body.next().await {
                let chunk = chunk.map_err(|e| transport(e.to_string()))?;
                if body.len() + chunk.len() > limit {
                    return Err(transport("response too large".into()));
                }
                body.extend_from_slice(&chunk);
            }
            let response = crate::network::Response {
                status: response.status,
                headers: response.headers,
                body,
            };
            check_status(&response, true)?;
            return messages(&response)?
                .into_iter()
                .find_map(|message| reply_to(id, message))
                .unwrap_or_else(|| Err(transport(format!("no reply to {method}"))));
        }
        let mut decoder = SseDecoder::new(limit);
        while let Some(chunk) = response.body.next().await {
            let chunk = chunk.map_err(|e| transport(e.to_string()))?;
            for mut message in decoder.feed(&chunk)? {
                if message.get("id").is_none()
                    && let Some(method) = message["method"].as_str().map(str::to_owned)
                {
                    let params = message["params"].take();
                    if !notifications.send(method, params).await {
                        return Err(transport("cancelled".into()));
                    }
                } else if let Some(reply) = reply_to(id, message) {
                    return reply;
                }
            }
        }
        Err(transport("the server closed the connection".into()))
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
    fn events_are_decoded_across_chunks_and_bounded() {
        let mut decoder = SseDecoder::new(64);
        assert!(decoder.feed(b": hi\r\ndata: {\"a\"").unwrap().is_empty());
        assert!(decoder.feed(b":1}\r\n\r").unwrap().is_empty());
        assert_eq!(
            decoder.feed(b"\ndata:{\"a\":2}\n\n").unwrap(),
            [json!({"a": 1}), json!({"a": 2})]
        );
        assert!(decoder.feed(&[b'x'; 65]).is_err());
    }

    #[test]
    fn json_batches_are_flattened_and_garbage_is_rejected() {
        let parsed = messages(&response("application/json", "[{\"id\":1},{\"id\":2}]")).unwrap();
        assert_eq!(parsed.len(), 2);
        assert!(messages(&response("application/json", "{oops")).is_err());
    }
}
