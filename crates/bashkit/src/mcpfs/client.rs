//! MCP client boundary: one JSON-RPC request method, implemented by the
//! built-in Streamable HTTP transport or by the host.
//!
//! Decision: the trait speaks raw JSON-RPC (`method`, `params` → `result`)
//! instead of typed MCP calls. Bashkit owns the protocol logic (handshake,
//! pagination, skills manifests, result selection) once; hosts only move
//! bytes, which keeps Python/Node callbacks and SDK adapters one function.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

/// MCP protocol revision sent in `initialize`.
pub const PROTOCOL_VERSION: &str = "2025-11-25";

/// Error returned by an [`McpClient`].
#[derive(Debug, Clone, PartialEq)]
pub enum McpError {
    /// JSON-RPC error object returned by the server.
    Rpc {
        /// JSON-RPC error code (`-32601` = method not found).
        code: i64,
        /// Server-supplied message.
        message: String,
        /// Optional structured error data.
        data: Option<Value>,
    },
    /// The request could not be delivered or the reply was malformed.
    Transport(String),
    /// No reply within the request deadline.
    Timeout,
}

impl McpError {
    /// JSON-RPC "method not found".
    pub const METHOD_NOT_FOUND: i64 = -32601;

    pub(crate) fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc { code, .. } if *code == Self::METHOD_NOT_FOUND)
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Same wording as rmcp's McpError display, which mcpfs prints.
            Self::Rpc { code, message, .. } => write!(f, "Mcp error: {code}: {message}"),
            Self::Transport(message) => f.write_str(message),
            Self::Timeout => f.write_str("request timed out"),
        }
    }
}

impl std::error::Error for McpError {}

/// Where a client puts the notifications of one streaming request, in the
/// order the server sent them.
#[derive(Clone)]
pub struct McpNotifications(tokio::sync::mpsc::Sender<(String, Value)>);

impl McpNotifications {
    /// Holds one notification: a server that sends faster than the script
    /// reads has to wait, so nothing piles up here. THREAT[TM-MCP-013].
    pub(crate) fn channel() -> (Self, tokio::sync::mpsc::Receiver<(String, Value)>) {
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        (Self(sender), receiver)
    }

    /// Hand over one notification (`method`, `params`), waiting until the
    /// script has taken the one before. `false` when nobody listens any more.
    pub async fn send(&self, method: impl Into<String>, params: Value) -> bool {
        self.0.send((method.into(), params)).await.is_ok()
    }
}

/// A connection to one MCP server.
///
/// Implement this to expose a server Bashkit cannot reach itself: a stdio
/// process the host spawned, an in-process server, an SDK session with its own
/// OAuth, mTLS, and so on. The sandbox never sees credentials the client holds.
///
/// Implementations must be safe to call concurrently.
#[async_trait]
pub trait McpClient: Send + Sync {
    /// Send one JSON-RPC request and return its `result`.
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError>;

    /// Send one JSON-RPC request that must finish within `timeout`: tool calls
    /// and resource reads, whose limits come from
    /// [`McpLimits`](super::McpLimits).
    ///
    /// The default drops the [`request`](Self::request) future when the time is
    /// up and returns [`McpError::Timeout`]. Override it to pass the timeout to
    /// an SDK or to send `notifications/cancelled`, so that the server stops
    /// work nobody waits for. An implementation gets two more seconds for that
    /// before its future is dropped.
    async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        crate::time_compat::timeout(timeout, self.request(method, params))
            .await
            .unwrap_or(Err(McpError::Timeout))
    }

    /// Whether [`request_streaming`](Self::request_streaming) works. The
    /// default is `false`: events are then polled for, not pushed.
    fn supports_streaming(&self) -> bool {
        false
    }

    /// Send one long-lived JSON-RPC request (`events/stream`), pass on each
    /// notification that belongs to it, and return its `result` when the
    /// server ends it.
    ///
    /// The request has no timeout. Bashkit drops the future to cancel it: a
    /// client whose connection is shared (stdio) must send
    /// `notifications/cancelled` then, and has to pick this request's
    /// notifications out by `_meta["io.modelcontextprotocol/subscriptionId"]`.
    async fn request_streaming(
        &self,
        method: &str,
        _params: Value,
        _notifications: McpNotifications,
    ) -> Result<Value, McpError> {
        Err(McpError::Transport(format!(
            "{method}: this MCP client cannot stream"
        )))
    }

    /// Send one JSON-RPC notification. The default drops it.
    async fn notify(&self, _method: &str, _params: Value) -> Result<(), McpError> {
        Ok(())
    }

    /// Open the session and return the server's `initialize` result
    /// (`capabilities`, `serverInfo`, ...).
    ///
    /// The default performs the MCP handshake over [`request`](Self::request)
    /// and [`notify`](Self::notify). Clients wrapping an SDK session that is
    /// already initialized should return its stored result instead.
    ///
    /// A server's event types are mounted when the result's
    /// `capabilities.extensions` has `io.modelcontextprotocol/events`.
    async fn initialize(&self) -> Result<Value, McpError> {
        handshake(self).await
    }
}

/// The `initialize` handshake of protocol revision [`PROTOCOL_VERSION`].
pub(crate) async fn handshake<C: McpClient + ?Sized>(client: &C) -> Result<Value, McpError> {
    let result = client
        .request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                // No sampling, roots or elicitation: servers cannot ask the
                // sandbox to act (TM-MCP-007).
                "capabilities": {},
                "clientInfo": {"name": "bashkit-mcpfs", "version": env!("CARGO_PKG_VERSION")},
            }),
        )
        .await?;
    client
        .notify("notifications/initialized", json!({}))
        .await?;
    Ok(result)
}
