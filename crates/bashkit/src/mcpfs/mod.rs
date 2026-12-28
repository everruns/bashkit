//! MCP servers as files: native, mcpfs-compatible mounts (feature `mcpfs`).
//!
//! Mount one or more [MCP](https://modelcontextprotocol.io) servers as a
//! read-only tree of resources, skills and executable tools with the
//! interface of [openai/mcpfs](https://github.com/openai/mcpfs): same paths,
//! same name encoding, byte-identical tool and search scripts, same argument
//! grammar and output. Scripts written for mcpfs run unchanged.
//!
//! ```text
//! /mcp/search                      catalog search (`/mcp/search --tools QUERY`)
//! /mcp/docs/tools/search_docs      one executable script per tool
//! /mcp/docs/resources/foo/a/b/c    resource foo://a/b/c
//! /mcp/docs/skills/demo/SKILL.md   MCP Skills extension
//! /mcp/docs/events/mail.received/subscribe   MCP Events extension (not in mcpfs)
//! /mcp/tools, /mcp/resources, ...  merged views across servers
//! ```
//!
//! # Decisions
//!
//! - **Interface, not crates.** mcpfs needs FUSE or virtio-fs, a host helper
//!   binary and its own HTTP/TLS stack. The naming, tree, script generator and
//!   discovery logic are ported from mcpfs (Apache-2.0, Copyright (c) 2026
//!   OpenAI; files `tree.rs`, `tool.rs`, `tool/help.rs`, `tool.sh`,
//!   `search.rs`, `catalog_budget.rs`, `discovery.rs` keep upstream structure,
//!   see `NOTICE`). The mechanics are Bashkit's: an in-process read-only
//!   [`FileSystem`](crate::FileSystem), the `mcpfs` builtin standing in for
//!   the mcpfs guest helper binary, and [`McpClient`] transports.
//! - **Scripts run in the interpreter.** Tool files are the exact Bash
//!   scripts mcpfs generates, with `driver='mcpfs'`. Bashkit executes them, and
//!   their final `exec "$driver" invoke "$0" ...` reaches the builtin, which
//!   resolves `$0` through this `Bash`'s mount table. No new interpreter hook.
//! - **Zero startup cost.** Mounting allocates. Nothing connects until a
//!   script touches the mount (see `fs.rs`).
//! - **Isolation.** Sessions, catalogs and caches live in the mount owned by
//!   one `Bash`; nothing is process-wide. HTTP servers go through that `Bash`'s
//!   `HttpClient` (allowlist, credential injection, hooks), so tokens never
//!   enter the sandbox.
//! - **Off by default.** Feature `mcpfs` (user, 2026-12-09).
//!
//! See `knowledge/integrations/mcp-filesystem.md`.

mod builtin;
mod catalog_budget;
mod client;
mod discovery;
mod events;
mod fs;
#[cfg(feature = "http_client")]
mod http;
#[cfg(feature = "http_client")]
mod routing;
mod search;
#[doc(hidden)]
pub mod testing;
mod tool;
mod tree;
mod wire;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::time_compat::WallClock;

pub use client::{McpClient, McpError, McpNotifications, PROTOCOL_VERSION};

pub(crate) use builtin::Mcpfs as McpfsBuiltin;

/// Tool arguments are limited to 8 MiB, as in mcpfs. THREAT[TM-MCP-003].
pub(crate) const MAX_TOOL_INPUT: usize = 8 * 1024 * 1024;

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Resource limits for one mount.
///
/// Defaults are lower than mcpfs's (262,144 nodes, 64 MiB catalog, 16 MiB
/// cache) because many tenants share one process. THREAT[TM-MCP-002].
#[derive(Debug, Clone)]
pub struct McpLimits {
    /// Projected filesystem nodes across all servers (default 50,000).
    pub max_nodes: usize,
    /// Catalog bytes: decoded listings, generated scripts and the search
    /// snapshot (default 16 MiB).
    pub max_catalog_bytes: usize,
    /// Cached resource contents per server, entries (default 256).
    pub cache_entries: usize,
    /// Cached resource contents per server, bytes (default 4 MiB).
    pub cache_bytes: usize,
    /// How long one tool call may take (default 5 s, as in mcpfs). The `exec`
    /// deadline still applies, and Streamable HTTP servers stop at 10 minutes.
    pub tool_timeout: Duration,
    /// How long one resource read may take (default 5 s, as in mcpfs), with
    /// the same bounds as [`tool_timeout`](Self::tool_timeout).
    pub resource_timeout: Duration,
}

impl Default for McpLimits {
    fn default() -> Self {
        Self {
            max_nodes: 50_000,
            max_catalog_bytes: 16 * 1024 * 1024,
            cache_entries: 256,
            cache_bytes: 4 * 1024 * 1024,
            tool_timeout: discovery::REQUEST_TIMEOUT,
            resource_timeout: discovery::REQUEST_TIMEOUT,
        }
    }
}

#[derive(Clone)]
enum Source {
    Client(Arc<dyn McpClient>),
    #[cfg(feature = "http_client")]
    Http(String),
}

/// One MCP server to mount.
#[derive(Clone)]
pub struct McpServer {
    name: Option<String>,
    source: Source,
    resources: Vec<String>,
}

impl McpServer {
    /// A Streamable HTTP server, reached through the `Bash` instance's
    /// `HttpClient`: its URL must be allowed by
    /// [`NetworkAllowlist`](crate::NetworkAllowlist), and credentials come from
    /// [`BashBuilder::credential`](crate::BashBuilder::credential), never from
    /// the sandbox. mcpfs equivalent: `--server NAME https://host/mcp`.
    #[cfg(feature = "http_client")]
    pub fn http(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            source: Source::Http(url.into()),
            resources: Vec::new(),
        }
    }

    /// A server reached through a host-supplied [`McpClient`] (stdio process
    /// the host spawned, in-process server, SDK session).
    pub fn client(name: impl Into<String>, client: Arc<dyn McpClient>) -> Self {
        Self {
            name: Some(name.into()),
            source: Source::Client(client),
            resources: Vec::new(),
        }
    }

    /// Also expose a concrete resource URI the server does not list, such as
    /// a template instance. mcpfs equivalent: `--resource URI`.
    pub fn resource(mut self, uri: impl Into<String>) -> Self {
        self.resources.push(uri.into());
        self
    }
}

/// A set of MCP servers mounted at one path.
///
/// ```rust
/// # use bashkit::{McpMount, McpServer, mcpfs::testing::FixtureClient};
/// # use std::sync::Arc;
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> bashkit::Result<()> {
/// let mut bash = bashkit::Bash::builder()
///     .mcp_mount(
///         "/mcp",
///         McpMount::new().server(McpServer::client("demo", Arc::new(FixtureClient::new("")))),
///     )
///     .build();
/// let out = bash.exec("/mcp/demo/tools/do_stuff --foo 7").await?;
/// assert_eq!(out.stdout, "{\"foo\":7}\n");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct McpMount {
    servers: Vec<McpServer>,
    single: bool,
    limits: McpLimits,
    /// Set by [`McpMount::share_catalog`]: clones mount one filesystem.
    shared: Option<Arc<Mutex<Option<Arc<fs::McpFs>>>>>,
}

impl Default for McpMount {
    fn default() -> Self {
        Self::new()
    }
}

impl McpMount {
    /// A multi-server mount: each server under `/<mount>/<name>/`, plus merged
    /// `tools/`, `resources/`, `skills/` views and `search` (mcpfs
    /// `--server NAME URI` layout).
    pub fn new() -> Self {
        Self {
            servers: Vec::new(),
            single: false,
            limits: McpLimits::default(),
            shared: None,
        }
    }

    /// A single-server mount: the server's `tools/`, `resources/`, `skills/`
    /// and `search` directly under the mount (mcpfs `mount URI DIR` layout).
    pub fn single(server: McpServer) -> Self {
        Self {
            servers: vec![server],
            single: true,
            limits: McpLimits::default(),
            shared: None,
        }
    }

    /// Add a server.
    pub fn server(mut self, server: McpServer) -> Self {
        self.servers.push(server);
        self.single = false;
        self
    }

    /// Replace the resource limits.
    pub fn limits(mut self, limits: McpLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Let every `Bash` built from clones of this mount share one set of
    /// sessions, catalog and cache: discovery runs once, not once per
    /// instance. Only for instances of the **same tenant** (same credentials
    /// and network policy); the first instance's HTTP client serves them all.
    /// [`BashTool`](crate::BashTool) does this for its per-call shells.
    pub fn share_catalog(mut self) -> Self {
        self.shared.get_or_insert_with(Arc::default);
        self
    }

    /// Server names, for prompt text.
    #[cfg(feature = "bash_tool")]
    pub(crate) fn server_names(&self) -> Vec<&str> {
        self.servers
            .iter()
            .filter_map(|server| server.name.as_deref())
            .collect()
    }

    #[cfg(feature = "bash_tool")]
    pub(crate) fn is_single(&self) -> bool {
        self.single
    }

    /// The filesystem for one `Bash`: shared when [`Self::share_catalog`] was
    /// set, else fresh.
    pub(crate) fn into_shared_fs(
        self,
        clock: WallClock,
        #[cfg(feature = "http_client")] http: Option<Arc<crate::network::HttpClient>>,
    ) -> Arc<fs::McpFs> {
        let Some(shared) = self.shared.clone() else {
            return Arc::new(self.into_fs(
                clock,
                #[cfg(feature = "http_client")]
                http,
            ));
        };
        let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
        slot.get_or_insert_with(|| {
            Arc::new(self.into_fs(
                clock,
                #[cfg(feature = "http_client")]
                http,
            ))
        })
        .clone()
    }

    /// Resolve sources against the `Bash` instance's HTTP client.
    #[cfg_attr(
        not(feature = "http_client"),
        allow(clippy::infallible_destructuring_match)
    )]
    pub(crate) fn into_fs(
        self,
        clock: WallClock,
        #[cfg(feature = "http_client")] http: Option<Arc<crate::network::HttpClient>>,
    ) -> fs::McpFs {
        let servers = self
            .servers
            .into_iter()
            .map(|server| {
                let client: Arc<dyn McpClient> = match server.source {
                    Source::Client(client) => client,
                    #[cfg(feature = "http_client")]
                    Source::Http(url) => Arc::new(http::HttpMcpClient::new(url, http.clone())),
                };
                ServerSpec {
                    name: if self.single { None } else { server.name },
                    client,
                    resources: server.resources,
                }
            })
            .collect();
        fs::McpFs::new(servers, !self.single, self.limits, clock)
    }
}

/// A server with its transport resolved.
pub(crate) struct ServerSpec {
    pub(crate) name: Option<String>,
    pub(crate) client: Arc<dyn McpClient>,
    pub(crate) resources: Vec<String>,
}

impl ServerSpec {
    pub(crate) fn label(&self) -> &str {
        self.name.as_deref().unwrap_or("(default)")
    }
}

// THREAT[TM-MCP-006]: per-instance registry, sessions and caches; nothing
// MCP-related is process-wide.
/// MCP mounts of one `Bash` instance, so the `mcpfs` builtin can map a tool
/// path back to its mount. Per instance: one tenant never sees another's.
#[derive(Default)]
pub(crate) struct Registry {
    mounts: Mutex<Vec<(PathBuf, Arc<fs::McpFs>)>>,
    pub(crate) before_call: Vec<crate::hooks::Interceptor<crate::hooks::McpCallEvent>>,
    pub(crate) after_call: Vec<crate::hooks::Interceptor<crate::hooks::McpCallResult>>,
}

impl Registry {
    pub(crate) fn with_hooks(
        before_call: Vec<crate::hooks::Interceptor<crate::hooks::McpCallEvent>>,
        after_call: Vec<crate::hooks::Interceptor<crate::hooks::McpCallResult>>,
    ) -> Self {
        Self {
            mounts: Mutex::default(),
            before_call,
            after_call,
        }
    }

    pub(crate) fn add(&self, path: PathBuf, fs: Arc<fs::McpFs>) {
        let mut mounts = self.mounts.lock().unwrap_or_else(|p| p.into_inner());
        mounts.retain(|(existing, _)| *existing != path);
        mounts.push((path, fs));
    }

    pub(crate) fn get(&self, path: &Path) -> Option<Arc<fs::McpFs>> {
        self.mounts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(existing, _)| existing == path)
            .map(|(_, fs)| fs.clone())
    }

    pub(crate) fn remove(&self, path: &Path) {
        self.mounts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(existing, _)| existing != path);
    }

    /// The deepest mount containing `path`: its path, filesystem, and `path`
    /// relative to it.
    pub(crate) fn find(&self, path: &Path) -> Option<(PathBuf, Arc<fs::McpFs>, PathBuf)> {
        let mounts = self.mounts.lock().unwrap_or_else(|p| p.into_inner());
        mounts
            .iter()
            .filter_map(|(mount, fs)| {
                let rest = path.strip_prefix(mount).ok()?;
                Some((mount.clone(), fs.clone(), rest.to_path_buf()))
            })
            .max_by_key(|(mount, ..)| mount.components().count())
    }
}
