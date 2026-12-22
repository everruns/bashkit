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
    async fn initialize(&self) -> Result<Value, McpError> {
        let result = self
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
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result)
    }
}
