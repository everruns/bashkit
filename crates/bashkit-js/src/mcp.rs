//! `mcp` option: MCP servers mounted as files (openai/mcpfs interface).
//!
//! The TS wrapper validates the option, merges `url` servers into the
//! network allowlist and credentials, and calls `mountMcp(path, config,
//! dispatcher?)` once per mount. This module builds the core [`McpMount`] and
//! forwards `request` servers to one JS dispatcher per mount.
//!
//! Decision: request callbacks run on the Node event loop through a
//! threadsafe function, like `FileSystem.lazy()`. Synchronous entry points
//! (`executeSync()`) block that loop, so a callback they wait on could never
//! run; such calls fail at once with [`MCP_SYNC_ERROR`]. `url` servers do not
//! touch JS and work from sync and async entry points alike.
//!
//! Wire format, request: `{"server":N,"method":M,"params":P}`; response:
//! `{"result":R}` or `{"error":{"message":S,"code"?:N}}`.

use std::sync::Arc;
use std::thread::ThreadId;

use bashkit::{McpClient, McpError, McpLimits, McpMount, McpServer, async_trait};
use serde::Deserialize;

use crate::lazy_fs::LazyFsTsfn;

pub(crate) const MCP_SYNC_ERROR: &str = "mcp request callbacks require async access (execute()); executeSync() would deadlock because the JS event loop is blocked";
const MCP_HELPER_THREAD_ERROR: &str = "mcp request callbacks only run inside execute()";
/// Upper bound on one raw callback response; the catalog budget
/// (`McpLimits`) bounds what is kept.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireMount {
    #[serde(default)]
    single: bool,
    tool_timeout_ms: Option<u32>,
    resource_timeout_ms: Option<u32>,
    servers: Vec<WireServer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireServer {
    name: String,
    url: Option<String>,
    #[serde(default)]
    callback: bool,
    #[serde(default)]
    resources: Vec<String>,
}

#[derive(Deserialize)]
struct WireError {
    message: Option<String>,
    code: Option<f64>,
}

#[derive(Deserialize)]
struct WireResponse {
    result: Option<serde_json::Value>,
    error: Option<WireError>,
}

struct JsMcpClient {
    callback: Arc<LazyFsTsfn>,
    server: usize,
    js_thread: ThreadId,
}

#[async_trait]
impl McpClient for JsMcpClient {
    async fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        if std::thread::current().id() == self.js_thread {
            return Err(McpError::Transport(MCP_SYNC_ERROR.into()));
        }
        if !crate::lazy_fs::in_execution_scope() {
            return Err(McpError::Transport(MCP_HELPER_THREAD_ERROR.into()));
        }
        let request = serde_json::json!({
            "server": self.server,
            "method": method,
            "params": params,
        })
        .to_string();
        let failed = || McpError::Transport("mcp request callback failed".into());
        let _permit = crate::callback_semaphore()
            .acquire()
            .await
            .map_err(|_| failed())?;
        let promise = self
            .callback
            .call_async(request)
            .await
            .map_err(|_| failed())?;
        let raw = promise.await.map_err(|_| failed())?;
        if raw.len() > MAX_RESPONSE_BYTES {
            return Err(McpError::Transport(
                "mcp request callback response is too large".into(),
            ));
        }
        let resp: WireResponse = serde_json::from_str(&raw).map_err(|_| {
            McpError::Transport("mcp request callback returned a malformed response".into())
        })?;
        if let Some(err) = resp.error {
            let message = err.message.unwrap_or_default();
            return Err(match err.code.filter(|c| c.is_finite()) {
                Some(code) => McpError::Rpc {
                    code: code as i64,
                    message,
                    data: None,
                },
                None => McpError::Transport(message),
            });
        }
        Ok(resp.result.unwrap_or(serde_json::Value::Null))
    }
}

/// Build the mount described by the wrapper's JSON `config`.
pub(crate) fn build_mount(config: &str, dispatcher: Option<LazyFsTsfn>) -> napi::Result<McpMount> {
    let invalid = |msg: String| napi::Error::from_reason(format!("mcp: {msg}"));
    let wire: WireMount =
        serde_json::from_str(config).map_err(|e| invalid(format!("invalid mount config: {e}")))?;
    if wire.servers.is_empty() {
        return Err(invalid("'servers' must not be empty".into()));
    }
    if wire.single && wire.servers.len() != 1 {
        return Err(invalid("'single' needs exactly one server".into()));
    }
    let callback = dispatcher.map(Arc::new);
    let js_thread = std::thread::current().id();
    let mut servers = Vec::with_capacity(wire.servers.len());
    for (index, s) in wire.servers.into_iter().enumerate() {
        if s.name.is_empty() || s.name.contains('/') {
            return Err(invalid(format!("invalid server name '{}'", s.name)));
        }
        let server = match (s.url, s.callback) {
            (Some(url), false) => McpServer::http(&s.name, url),
            (None, true) => {
                let callback = callback
                    .clone()
                    .ok_or_else(|| invalid("request servers need a dispatcher".into()))?;
                McpServer::client(
                    &s.name,
                    Arc::new(JsMcpClient {
                        callback,
                        server: index,
                        js_thread,
                    }),
                )
            }
            _ => {
                return Err(invalid(format!(
                    "server '{}' needs exactly one of 'url' or 'request'",
                    s.name
                )));
            }
        };
        servers.push(
            s.resources
                .iter()
                .fold(server, |server, uri| server.resource(uri)),
        );
    }
    let mount = if wire.single {
        McpMount::single(servers.remove(0))
    } else {
        servers.into_iter().fold(McpMount::new(), McpMount::server)
    };
    let millis = |ms: u32| std::time::Duration::from_millis(u64::from(ms));
    let mut limits = McpLimits::default();
    if let Some(ms) = wire.tool_timeout_ms {
        limits.tool_timeout = millis(ms);
    }
    if let Some(ms) = wire.resource_timeout_ms {
        limits.resource_timeout = millis(ms);
    }
    Ok(mount.limits(limits))
}
