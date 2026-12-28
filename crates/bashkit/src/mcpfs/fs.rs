//! Read-only [`FileSystem`] over a discovered MCP catalog.
//!
//! Decisions:
//! - **Lazy.** Building the mount allocates; the first filesystem call below
//!   it runs `initialize` and discovery for every server concurrently. A
//!   failed discovery is not cached, so the next access retries. Discovery
//!   covers the whole mount (not one server) because the merged `tools/`,
//!   `resources/`, `skills/` views and the `search` snapshot need every
//!   catalog to keep mcpfs's names, and they appear only when non-empty.
//! - **Listing metadata is authoritative** (remote round-trip rules): stat,
//!   readdir and walks never call the server after discovery. Resource sizes
//!   come from the listing (0 when absent, as in mcpfs) and switch to the
//!   observed size after the first read.
//! - **Read-only.** Every mutation fails with `PermissionDenied`.

use std::collections::{HashMap, VecDeque};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::discovery::{self, Data, Session};
use super::tree::{Kind, Node, Paths, ROOT, Tree};
use super::{McpLimits, ServerSpec};
use crate::error::Result;
use crate::fs::{
    DirEntry, FileSystem, FileSystemExt, FileType, Metadata, ReadCharge, charge_dir_entry,
    charge_read,
};
use crate::time_compat::{Instant, SystemTime, WallClock};

/// The helper the generated scripts `exec`: the `mcpfs` builtin.
pub(crate) const HELPER: &str = "mcpfs";

pub(crate) struct Backend {
    pub(crate) session: Session,
    cache: Mutex<ResourceCache>,
}

impl Backend {
    /// A tool call may change remote state: drop cached contents.
    pub(crate) fn clear_cache(&self) {
        self.cache.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

pub(crate) struct Mounted {
    pub(crate) tree: Tree,
    pub(crate) backends: Vec<Backend>,
    mounted: SystemTime,
    resource_timeout: Duration,
    /// Sizes observed by reads, by inode.
    observed: Mutex<HashMap<u64, u64>>,
}

/// One MCP mount.
pub(crate) struct McpFs {
    servers: Vec<ServerSpec>,
    named: bool,
    limits: McpLimits,
    /// Dates the entries. A shared catalog keeps the clock of the first `Bash`.
    clock: WallClock,
    /// Replaced by `refresh`; in-flight users keep the old catalog.
    state: Mutex<Arc<tokio::sync::OnceCell<Arc<Mounted>>>>,
}

fn not_found() -> crate::Error {
    IoError::new(ErrorKind::NotFound, "No such file or directory").into()
}

// THREAT[TM-MCP-009]: the mount is read-only; every mutation is refused.
fn read_only() -> crate::Error {
    IoError::new(ErrorKind::PermissionDenied, "Read-only file system").into()
}

fn not_dir() -> crate::Error {
    IoError::new(ErrorKind::NotADirectory, "Not a directory").into()
}

impl McpFs {
    pub(crate) fn new(
        servers: Vec<ServerSpec>,
        named: bool,
        limits: McpLimits,
        clock: WallClock,
    ) -> Self {
        Self {
            servers,
            named,
            limits,
            clock,
            state: Mutex::new(Arc::new(tokio::sync::OnceCell::new())),
        }
    }

    /// The discovered mount, discovering on first use.
    pub(crate) async fn mounted(&self) -> Result<Arc<Mounted>> {
        let cell = self.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
        cell.get_or_try_init(|| async {
            tokio::time::timeout(discovery::DISCOVERY_TIMEOUT, self.discover())
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("MCP discovery timed out")))
                .map(Arc::new)
                .map_err(|e| crate::Error::from(IoError::other(format!("mcpfs: {e:#}"))))
        })
        .await
        .cloned()
    }

    pub(crate) fn limits(&self) -> &McpLimits {
        &self.limits
    }

    /// Name of server `index` (`""` on a single-server mount).
    pub(crate) fn server_name(&self, index: usize) -> &str {
        self.servers
            .get(index)
            .and_then(|server| server.name.as_deref())
            .unwrap_or_default()
    }

    /// Drop the catalog; the next access rediscovers.
    pub(crate) fn refresh(&self) {
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) =
            Arc::new(tokio::sync::OnceCell::new());
    }

    async fn discover(&self) -> anyhow::Result<Mounted> {
        anyhow::ensure!(
            !self.servers.is_empty(),
            "at least one MCP server is required"
        );
        let paths = Paths::for_mount_with(
            self.servers.len(),
            self.named,
            self.limits.max_nodes,
            self.limits.max_catalog_bytes,
        )?;
        let helper = Path::new(HELPER);
        let started = futures_util::future::join_all(self.servers.iter().zip(paths).map(
            |(server, paths)| async move {
                let session = Session::connect(server.client.clone()).await?;
                let tree = discovery::catalog(&session, &server.resources, helper, paths).await?;
                anyhow::Ok((session, tree))
            },
        ))
        .await;
        let mut sessions = Vec::new();
        let mut trees = Vec::new();
        for (server, result) in self.servers.iter().zip(started) {
            let (session, tree) =
                result.map_err(|e| e.context(format!("MCP server {}", server.label())))?;
            sessions.push(session);
            trees.push((server.name.clone().unwrap_or_default(), tree));
        }
        let mut tree = if self.named {
            Tree::merge(trees)?
        } else {
            trees
                .pop()
                .map(|(_, tree)| tree)
                .unwrap_or_else(|| unreachable!())
        };
        tree.add_search(helper)?;
        let backends = sessions
            .into_iter()
            .map(|session| Backend {
                session,
                cache: Mutex::new(ResourceCache::new(
                    self.limits.cache_entries,
                    self.limits.cache_bytes,
                )),
            })
            .collect();
        Ok(Mounted {
            tree,
            backends,
            mounted: self.clock.system_now(),
            resource_timeout: self.limits.resource_timeout,
            observed: Mutex::default(),
        })
    }

    /// Resolve a mount-relative path to an inode.
    pub(crate) fn lookup(tree: &Tree, path: &Path) -> Option<u64> {
        let mut ino = ROOT;
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir => ino = tree.node(ino)?.parent,
                Component::Normal(name) => {
                    let node = tree.node(ino)?;
                    ino = node.child(name.to_str()?)?;
                }
                Component::Prefix(_) => return None,
            }
        }
        Some(ino)
    }

    async fn node(&self, path: &Path) -> Result<(Arc<Mounted>, u64)> {
        let mounted = self.mounted().await?;
        let ino = Self::lookup(&mounted.tree, path).ok_or_else(not_found)?;
        Ok((mounted, ino))
    }
}

impl Mounted {
    fn metadata(&self, ino: u64) -> Metadata {
        let node = self.tree.node(ino).expect("inode from tree");
        let (file_type, mode, size) = match &node.entry.kind {
            Kind::Directory => (FileType::Directory, 0o555, 0),
            Kind::Tool(tool) => (FileType::File, 0o555, tool.script.len() as u64),
            Kind::Search(script) => (FileType::File, 0o555, script.len() as u64),
            Kind::Text(text) => (FileType::File, 0o444, text.len() as u64),
            Kind::Subscribe(event) => (FileType::File, 0o555, event.script.len() as u64),
            Kind::Resource(_) => {
                let observed = self.observed.lock().unwrap_or_else(|p| p.into_inner());
                (
                    FileType::File,
                    0o444,
                    observed.get(&ino).copied().unwrap_or(node.entry.size),
                )
            }
        };
        Metadata {
            file_type,
            size,
            mode,
            modified: self.mounted,
            created: self.mounted,
            ..Metadata::default()
        }
    }

    async fn read(&self, ino: u64, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        let node: &Node = self.tree.node(ino).ok_or_else(not_found)?;
        let bytes: Arc<[u8]> = match &node.entry.kind {
            Kind::Directory => {
                return Err(IoError::new(ErrorKind::IsADirectory, "Is a directory").into());
            }
            Kind::Tool(tool) => tool.script.clone(),
            Kind::Search(bytes) | Kind::Text(bytes) => bytes.clone(),
            Kind::Subscribe(event) => event.script.clone(),
            Kind::Resource(resource) => {
                let backend = &self.backends[node.server];
                let cached = backend
                    .cache
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&resource.uri);
                let data = match cached {
                    Some(data) => data,
                    None => {
                        let data =
                            discovery::read(&backend.session, resource, self.resource_timeout)
                                .await
                                .map_err(|e| IoError::other(format!("mcpfs: {e:#}")))?;
                        backend
                            .cache
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .put(resource.uri.clone(), data.clone());
                        data
                    }
                };
                self.observed
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(ino, data.bytes.len() as u64);
                data.bytes
            }
        };
        charge_read(charge, bytes.len())?;
        Ok(bytes.to_vec())
    }
}

#[async_trait]
impl FileSystemExt for McpFs {}

#[async_trait]
impl FileSystem for McpFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_file_bounded(path, None).await
    }

    async fn read_file_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        let (mounted, ino) = self.node(path).await?;
        mounted.read(ino, charge).await
    }

    async fn write_file(&self, _path: &Path, _content: &[u8]) -> Result<()> {
        Err(read_only())
    }

    async fn append_file(&self, _path: &Path, _content: &[u8]) -> Result<()> {
        Err(read_only())
    }

    async fn mkdir(&self, _path: &Path, _recursive: bool) -> Result<()> {
        Err(read_only())
    }

    async fn remove(&self, _path: &Path, _recursive: bool) -> Result<()> {
        Err(read_only())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        let (mounted, ino) = self.node(path).await?;
        Ok(mounted.metadata(ino))
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.read_dir_bounded(path, None).await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        let entries = self.read_dir(path).await?;
        if entries.len() > max_entries {
            return Err(crate::fs::fs_errors::directory_entry_limit());
        }
        Ok(entries)
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        let (mounted, ino) = self.node(path).await?;
        let node = mounted.tree.node(ino).ok_or_else(not_found)?;
        if !matches!(node.entry.kind, Kind::Directory) {
            return Err(not_dir());
        }
        let mut entries = Vec::with_capacity(node.children.len());
        for (name, child) in &node.children {
            charge_dir_entry(charge, name.len())?;
            entries.push(DirEntry {
                name: name.clone(),
                metadata: mounted.metadata(*child),
            });
        }
        Ok(entries)
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        // A failed discovery is an error, not an empty mount.
        let mounted = self.mounted().await?;
        Ok(Self::lookup(&mounted.tree, path).is_some())
    }

    async fn rename(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn copy(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn symlink(&self, _target: &Path, _link: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn read_link(&self, path: &Path) -> Result<std::path::PathBuf> {
        self.node(path).await?;
        Err(IoError::new(ErrorKind::InvalidInput, "Invalid argument").into())
    }

    async fn chmod(&self, _path: &Path, _mode: u32) -> Result<()> {
        Err(read_only())
    }
}

/// Bounded TTL cache of resource contents for one server (mcpfs `cache.rs`
/// semantics: entry and byte caps, per-resource TTL, cleared by tool calls).
struct ResourceCache {
    max_entries: usize,
    max_bytes: usize,
    bytes: usize,
    // Most recently used at the back.
    entries: VecDeque<(String, Data, Instant)>,
}

impl ResourceCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries,
            max_bytes,
            bytes: 0,
            entries: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn get(&mut self, uri: &str) -> Option<Data> {
        let index = self.entries.iter().position(|(key, ..)| key == uri)?;
        let (key, data, expires) = self.entries.remove(index)?;
        self.bytes -= data.bytes.len();
        if Instant::now() >= expires {
            return None;
        }
        let found = data.clone();
        self.bytes += data.bytes.len();
        self.entries.push_back((key, data, expires));
        Some(found)
    }

    fn put(&mut self, uri: String, data: Data) {
        if data.ttl.is_zero() || data.bytes.len() > self.max_bytes || self.max_entries == 0 {
            return;
        }
        if let Some(index) = self.entries.iter().position(|(key, ..)| *key == uri)
            && let Some((_, old, _)) = self.entries.remove(index)
        {
            self.bytes -= old.bytes.len();
        }
        while self.entries.len() >= self.max_entries
            || self.bytes + data.bytes.len() > self.max_bytes
        {
            let Some((_, old, _)) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= old.bytes.len();
        }
        let expires = Instant::now() + data.ttl;
        self.bytes += data.bytes.len();
        self.entries.push_back((uri, data, expires));
    }
}
