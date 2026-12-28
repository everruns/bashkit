use crate::shared_sort::SharedSort as _;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::mcpfs::catalog_budget::CatalogBudget;
use crate::mcpfs::events::EventType;

pub(crate) const ROOT: u64 = 1;
pub(crate) const MIME: &str = "user.mcp.mime_type";
pub(crate) const URI: &str = "user.mcp.uri";
pub(crate) const NAME: &str = "user.mcp.name";
pub(crate) const DESCRIPTION: &str = "user.mcp.description";
pub(crate) const FRONTMATTER: &str = "user.mcp.frontmatter";
// `events` is Bashkit's addition: mcpfs has no events.
pub(crate) const NAMESPACES: [&str; 4] = ["tools", "resources", "skills", "events"];

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Resource {
    pub(crate) uri: String,
    pub(crate) digest: Option<String>,
    pub(crate) expected_size: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct Tool {
    pub(crate) name: String,
    pub(crate) script: Arc<[u8]>,
}

/// One advertised file or directory, with its original MCP identity.
#[derive(Clone, Debug, Default)]
pub(crate) enum Kind {
    #[default]
    Directory,
    Resource(Resource),
    Tool(Tool),
    Search(Arc<[u8]>),
    /// Generated text beside an event type's `subscribe` script.
    Text(Arc<[u8]>),
    Subscribe(Arc<EventType>),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub(crate) kind: Kind,
    pub(crate) attrs: BTreeMap<&'static str, Vec<u8>>,
    pub(crate) size: u64,
}

impl Entry {
    /// Build a resource inode from its advertised identity and metadata.
    pub(crate) fn resource(uri: &str, desc: &Value) -> Self {
        let size = desc["size"].as_u64();
        let mime = desc["mimeType"].as_str();
        let kind = if mime == Some("inode/directory") {
            Kind::Directory
        } else {
            Kind::Resource(Resource {
                uri: uri.into(),
                digest: None,
                expected_size: None,
            })
        };
        let mut attrs = BTreeMap::from([(URI, uri.as_bytes().to_vec())]);
        for (field, attr) in [("name", NAME), ("description", DESCRIPTION)] {
            if let Some(text) = desc[field].as_str() {
                attrs.insert(attr, text.as_bytes().to_vec());
            }
        }
        if let Some(mime) = mime {
            attrs.insert(MIME, mime.as_bytes().to_vec());
        }
        Self {
            kind,
            attrs,
            size: size.unwrap_or(0),
        }
    }

    fn payload_bytes(&self) -> usize {
        let identity = match &self.kind {
            Kind::Directory => 0,
            Kind::Resource(resource) => {
                resource.uri.capacity() + resource.digest.as_ref().map_or(0, String::capacity)
            }
            Kind::Tool(tool) => tool.name.capacity() + tool.script.len(),
            Kind::Search(bytes) | Kind::Text(bytes) => bytes.len(),
            Kind::Subscribe(event) => event.name.capacity() + event.script.len(),
        };
        identity
            + self
                .attrs
                .values()
                .map(|v| size_of::<(&str, Vec<u8>)>() + v.capacity())
                .sum::<usize>()
    }
}

fn bounded(s: String) -> String {
    if s.len() <= 255 {
        s
    } else {
        format!(
            "~sha256-{}",
            crate::mcpfs::hex(&Sha256::digest(s.as_bytes()))
        )
    }
}

/// Encode a remote name as one Linux path component. Tilde is reserved for driver markers.
// THREAT[TM-MCP-001]: server-chosen names never contain `/`, NUL, `.` or `..`
// as a component; every path the tree serves stays inside the mount.
pub(crate) fn component(s: &str) -> String {
    if s.is_empty() {
        return "~empty".into();
    }
    let mut out = String::new();
    if s.len() <= 255 {
        encode_bytes(s.as_bytes(), s != "." && s != "..", &mut out);
        return bounded(out);
    }
    // Percent encoding cannot shorten a component. Hash its original encoding
    // in fixed-sized chunks to preserve the on-disk name with bounded scratch.
    let mut hash = Sha256::new();
    for chunk in s.as_bytes().chunks(256) {
        out.clear();
        encode_bytes(chunk, true, &mut out);
        hash.update(out.as_bytes());
    }
    format!("~sha256-{}", crate::mcpfs::hex(&hash.finalize()))
}

fn encode_bytes(bytes: &[u8], allow_dot: bool, out: &mut String) {
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (b == b'.' && allow_dot) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
}

/// Preserve URI spelling, authority, empty segments, query and fragment without URL normalization.
pub(crate) fn uri_path(uri: &str) -> Vec<String> {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return vec!["~raw".into(), component(uri)];
    };
    let mut path = vec![component(scheme)];
    let rest = match rest.strip_prefix("//") {
        Some(s) => s,
        None => {
            path.push("~opaque".into());
            rest
        }
    };
    let (base, suffix) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let mut length = path.iter().map(|part| part.len() + 1).sum::<usize>();
    let mut segments = base.split('/').peekable();
    while let Some(segment) = segments.next() {
        let mut part = component(segment);
        if segments.peek().is_none() && !suffix.is_empty() {
            part = bounded(format!("{part}~suffix{}", component(suffix)));
        }
        length += part.len() + 1;
        if length > 3000 {
            // Stop before allocating every segment of an oversized URI.
            path.truncate(1);
            path.push(format!(
                "~uri-{}",
                crate::mcpfs::hex(&Sha256::digest(uri.as_bytes()))
            ));
            break;
        }
        path.push(part);
    }
    path
}

// Count projected path components before retaining their strings or expanding them
// into inodes. A conservative bound also limits temporary, unshared path keys.
#[cfg(test)]
const MAX_PROJECTED_NODES: usize = 262_144;

pub(crate) struct Paths {
    paths: BTreeMap<Vec<String>, usize>,
    entries: Vec<Entry>,
    pub(crate) bytes: CatalogBudget,
    remaining: Arc<Mutex<usize>>,
    projections: usize,
}

impl Paths {
    #[cfg(test)]
    pub(crate) fn for_mount(servers: usize, named: bool) -> Result<Vec<Self>> {
        Self::with_limit(servers, named, MAX_PROJECTED_NODES)
    }

    /// Paths for one mount with Bashkit's configurable node and byte caps.
    pub(crate) fn for_mount_with(
        servers: usize,
        named: bool,
        max_nodes: usize,
        max_bytes: usize,
    ) -> Result<Vec<Self>> {
        Self::with_limits(
            servers,
            named,
            max_nodes,
            CatalogBudget::with_limit(max_bytes),
        )
    }

    #[cfg(test)]
    fn with_limit(servers: usize, named: bool, limit: usize) -> Result<Vec<Self>> {
        Self::with_limits(servers, named, limit, CatalogBudget::default())
    }

    fn with_limits(
        servers: usize,
        named: bool,
        limit: usize,
        bytes: CatalogBudget,
    ) -> Result<Vec<Self>> {
        // Each backend gets a root. Named mounts add a merged root. All mounts add search.
        let remaining = limit
            .checked_sub(servers)
            .and_then(|n| n.checked_sub(1 + usize::from(named)))
            .context("catalog exceeds projected node limit")?;
        let remaining = Arc::new(Mutex::new(remaining));
        Ok((0..servers)
            .map(|_| Self {
                paths: BTreeMap::new(),
                entries: Vec::new(),
                bytes: bytes.clone(),
                remaining: remaining.clone(),
                projections: if named { 2 } else { 1 },
            })
            .collect())
    }

    pub(crate) fn json_bytes(&self, value: &Value) -> Result<Vec<u8>> {
        self.bytes
            .write_bytes(|out| Ok(serde_json::to_writer(out, value)?))
    }

    /// Build an executable inode and expose the tool's wire schemas verbatim as JSON.
    pub(crate) fn tool_entry(&self, name: &str, desc: &Value, executable: &Path) -> Result<Entry> {
        // Help and option rendering have per-tool bounds. The helper path is
        // the one caller-supplied part without such a limit.
        let available = self
            .bytes
            .remaining()
            .saturating_sub(include_bytes!("tool.sh").len());
        crate::mcpfs::tool::quoted_len(executable.as_os_str().as_encoded_bytes(), available)
            .context("catalog exceeds mount byte limit")?;
        let mut attrs = BTreeMap::from([
            (NAME, name.as_bytes().to_vec()),
            (MIME, b"text/x-shellscript".to_vec()),
            (
                "user.mcp.input_schema",
                self.json_bytes(&desc["inputSchema"])?,
            ),
        ]);
        if let Some(schema) = desc.get("outputSchema") {
            attrs.insert("user.mcp.output_schema", self.json_bytes(schema)?);
        }
        if let Some(text) = desc["description"].as_str() {
            attrs.insert(DESCRIPTION, text.as_bytes().to_vec());
        }
        Ok(Entry {
            kind: Kind::Tool(Tool {
                name: name.into(),
                script: crate::mcpfs::tool::script(executable, name, desc).into(),
            }),
            attrs,
            size: 0,
        })
    }

    pub(crate) fn get(&self, path: &[String]) -> Option<&Entry> {
        self.paths.get(path).map(|&id| &self.entries[id])
    }

    pub(crate) fn insert(&mut self, path: Vec<String>, entry: Entry) -> Result<()> {
        self.store(path, entry)?;
        Ok(())
    }

    fn store(&mut self, path: Vec<String>, entry: Entry) -> Result<usize> {
        // A metadata update replaces the single record shared by both paths.
        self.bytes
            .charge(size_of::<Entry>() + entry.payload_bytes())?;
        let id = self.path_id(path, self.entries.len())?;
        if id == self.entries.len() {
            self.entries.push(entry);
        } else {
            self.entries[id] = entry;
        }
        Ok(id)
    }

    fn path_id(&mut self, path: Vec<String>, new_id: usize) -> Result<usize> {
        let path_bytes = path.capacity() * size_of::<String>()
            + path.iter().map(String::capacity).sum::<usize>();
        self.bytes.charge(path_bytes + size_of::<usize>())?;
        match self.paths.entry(path) {
            std::collections::btree_map::Entry::Occupied(slot) => Ok(*slot.get()),
            std::collections::btree_map::Entry::Vacant(slot) => {
                // A path reserves its ancestors, a possible ~value, and the
                // named mount's merged projection. A path may also be a hard link.
                let cost = (slot.key().len() + 1) * self.projections;
                let mut remaining = self.remaining.lock().unwrap_or_else(|p| p.into_inner());
                *remaining = remaining
                    .checked_sub(cost)
                    .context("catalog exceeds projected node limit")?;
                slot.insert(new_id);
                Ok(new_id)
            }
        }
    }
}

/// Add a resource to its ordinary namespace and mirror skill:// files under skills/.
pub(crate) fn add_resource(paths: &mut Paths, uri: &str, entry: Entry) -> Result<()> {
    insert_resource(paths, uri, entry, uri.starts_with("skill://"))
}

/// Project extension-declared skills using native URI schemes without colliding with skill:// names.
pub(crate) fn add_skill_file(paths: &mut Paths, uri: &str, entry: Entry) -> Result<()> {
    insert_resource(paths, uri, entry, true)
}

fn insert_resource(paths: &mut Paths, uri: &str, entry: Entry, show_skill: bool) -> Result<()> {
    let parts = uri_path(uri);
    let skill_path = show_skill.then(|| {
        let mut path = vec!["skills".into()];
        if uri.starts_with("skill://") {
            path.extend_from_slice(&parts[1..]);
        } else {
            path.push("~scheme".into());
            path.extend_from_slice(&parts);
        }
        path
    });
    let mut path = vec!["resources".into()];
    path.extend(parts);
    let id = paths.store(path, entry)?;
    if let Some(alias) = skill_path {
        ensure!(paths.path_id(alias, id)? == id, "conflicting skill path");
    }
    Ok(())
}

pub(crate) struct Node {
    pub(crate) parent: u64,
    pub(crate) nlink: u32,
    pub(crate) server: usize,
    pub(crate) entry: Entry,
    pub(crate) children: Vec<(String, u64)>,
}

impl Node {
    pub(crate) fn child(&self, name: &str) -> Option<u64> {
        let index = self
            .children
            .binary_search_by(|(key, _)| key.as_str().cmp(name))
            .ok()?;
        Some(self.children[index].1)
    }

    fn is_directory(&self) -> bool {
        matches!(self.entry.kind, Kind::Directory)
    }

    fn sort_children(&mut self) {
        self.children
            .shared_sort_by(|(left, _), (right, _)| left.cmp(right));
    }
}

pub(crate) struct Tree {
    nodes: Vec<Node>,
    bytes: CatalogBudget,
}

impl Tree {
    /// Assign stable inode numbers for a mounted catalog, relocating prefix files to ~value.
    pub(crate) fn build(paths: Paths) -> Result<Self> {
        let mut tree = Self::empty(paths.bytes)?;
        let mut entries = paths.entries;
        // A nonzero ino means the record moved into the tree on its first path.
        tree.bytes.charge(entries.len() * size_of::<u64>())?;
        let mut inodes = vec![0; entries.len()];
        let mut paths = paths.paths.into_iter().peekable();
        // The paths are ordered, so only the current branch needs a prefix stack.
        let mut parents: Vec<(String, u64)> = Vec::new();
        while let Some((mut path, id)) = paths.next() {
            ensure!(!path.is_empty(), "empty catalog path");
            let directory = if let Some(origin) = tree.node(inodes[id]) {
                origin.is_directory()
            } else {
                matches!(entries[id].kind, Kind::Directory)
            };
            if !directory
                && paths
                    .peek()
                    .is_some_and(|(next, _)| next.starts_with(&path))
            {
                path.push("~value".into());
            }
            let name = path.pop().context("empty catalog path")?;
            let shared = parents
                .iter()
                .zip(&path)
                .take_while(|((previous, _), part)| previous == *part)
                .count();
            parents.truncate(shared);
            let mut parent = parents.last().map_or(ROOT, |(_, ino)| *ino);
            for part in path.into_iter().skip(shared) {
                parent = tree.add_node(parent, part.clone(), Entry::default())?;
                parents.push((part, parent));
            }
            let directory_name = directory.then(|| name.clone());
            let ino = if inodes[id] == 0 {
                let ino = tree.add_node(parent, name, std::mem::take(&mut entries[id]))?;
                inodes[id] = ino;
                ino
            } else {
                tree.link_entry(parent, name, inodes[id])?
            };
            if let Some(name) = directory_name {
                parents.push((name, ino));
            }
        }
        for node in &mut tree.nodes {
            node.sort_children();
        }
        Ok(tree)
    }

    /// Import server trees, then hard-link their files into the merged namespaces.
    pub(crate) fn merge(servers: Vec<(String, Tree)>) -> Result<Self> {
        let bytes = servers
            .first()
            .context("missing server tree")?
            .1
            .bytes
            .clone();
        let mut tree = Self::empty(bytes)?;
        let mut labels = Vec::with_capacity(servers.len());
        let mut roots = Vec::with_capacity(servers.len());
        let mut names = BTreeSet::new();
        for (server, (name, source)) in servers.into_iter().enumerate() {
            ensure!(!name.is_empty(), "server name cannot be empty");
            let label = component(&name);
            let directory = if NAMESPACES.contains(&name.as_str()) || name == "search" {
                format!("~server-{name}")
            } else {
                label.clone()
            };
            ensure!(
                names.insert(directory.clone()),
                "duplicate server name: {name}"
            );
            let offset = tree.nodes.len() as u64;
            let root = offset + ROOT;
            tree.link(ROOT, directory, root)?;
            tree.nodes[0].nlink += 1;
            labels.push(label);
            roots.push(root);
            tree.nodes.extend(
                source
                    .nodes
                    .into_iter()
                    .enumerate()
                    .map(|(index, mut node)| {
                        node.server = server;
                        node.parent = if index == 0 {
                            ROOT
                        } else {
                            node.parent + offset
                        };
                        for (_, child) in &mut node.children {
                            *child += offset;
                        }
                        node
                    }),
            );
        }
        for namespace in NAMESPACES {
            let origins: Vec<_> = roots
                .iter()
                .filter_map(|&root| tree.node(root)?.child(namespace))
                .collect();
            if origins.is_empty() {
                continue;
            }
            let root = tree.add_node(ROOT, namespace.into(), Entry::default())?;
            let mut pending = vec![(root, origins)];
            while let Some((parent, origins)) = pending.pop() {
                if let [origin] = origins.as_slice() {
                    let origin = (origin - ROOT) as usize;
                    for index in 0..tree.nodes[origin].children.len() {
                        let (name, ino) = tree.nodes[origin].children[index].clone();
                        tree.add_alias(parent, name, &[ino], &mut pending)?;
                    }
                    continue;
                }
                let mut children = BTreeMap::<String, Vec<u64>>::new();
                for origin in origins {
                    for (name, ino) in &tree.nodes[(origin - ROOT) as usize].children {
                        children.entry(name.clone()).or_default().push(*ino);
                    }
                }
                for (name, origins) in children {
                    let conflict = origins.len() > 1
                        && origins.iter().any(|&ino| {
                            let node = &tree.nodes[(ino - ROOT) as usize];
                            !node.is_directory()
                                || node.entry.attrs.contains_key(URI)
                                || (namespace == "skills" && node.child("SKILL.md").is_some())
                                || (namespace == "events" && node.child("subscribe").is_some())
                        });
                    if conflict {
                        for ino in origins {
                            let label = &labels[tree.nodes[(ino - ROOT) as usize].server];
                            let name = bounded(format!("{label}:{name}"));
                            tree.add_alias(parent, name, &[ino], &mut pending)?;
                        }
                    } else {
                        tree.add_alias(parent, name, &origins, &mut pending)?;
                    }
                }
                tree.nodes[(parent - ROOT) as usize].sort_children();
            }
        }
        tree.nodes[0].sort_children();
        Ok(tree)
    }

    fn empty(bytes: CatalogBudget) -> Result<Self> {
        bytes.charge(size_of::<Node>())?;
        Ok(Self {
            nodes: vec![Node {
                parent: ROOT,
                nlink: 2,
                server: 0,
                entry: Entry::default(),
                children: Vec::new(),
            }],
            bytes,
        })
    }

    fn add_node(&mut self, parent: u64, name: String, entry: Entry) -> Result<u64> {
        let ino = self.nodes.len() as u64 + ROOT;
        self.bytes.charge(size_of::<Node>())?;
        self.link(parent, name, ino)?;
        let parent_node = &mut self.nodes[(parent - ROOT) as usize];
        let nlink = if matches!(entry.kind, Kind::Directory) {
            parent_node.nlink += 1;
            2
        } else {
            1
        };
        self.nodes.push(Node {
            parent,
            nlink,
            server: 0,
            entry,
            children: Vec::new(),
        });
        Ok(ino)
    }

    fn link(&mut self, parent: u64, name: String, ino: u64) -> Result<()> {
        self.bytes
            .charge(size_of::<(String, u64)>() + name.capacity())?;
        self.nodes[(parent - ROOT) as usize]
            .children
            .push((name, ino));
        Ok(())
    }

    fn add_alias(
        &mut self,
        parent: u64,
        name: String,
        origins: &[u64],
        pending: &mut Vec<(u64, Vec<u64>)>,
    ) -> Result<()> {
        // Multiple non-conflicting origins are structural directories.
        let child = match origins {
            [one] => self.link_entry(parent, name, *one)?,
            _ => self.add_node(parent, name, Entry::default())?,
        };
        if self.nodes[(child - ROOT) as usize].is_directory() {
            pending.push((child, origins.to_vec()));
        }
        Ok(())
    }

    /// Link files to their existing inode. Each directory has its own parent
    /// and child list, even when the server advertised metadata for it.
    fn link_entry(&mut self, parent: u64, name: String, ino: u64) -> Result<u64> {
        let origin = &self.nodes[(ino - ROOT) as usize];
        if origin.is_directory() {
            self.bytes.charge(origin.entry.payload_bytes())?;
            self.add_node(parent, name, origin.entry.clone())
        } else {
            self.link(parent, name, ino)?;
            self.nodes[(ino - ROOT) as usize].nlink += 1;
            Ok(ino)
        }
    }

    pub(crate) fn node(&self, ino: u64) -> Option<&Node> {
        self.nodes.get(usize::try_from(ino.checked_sub(1)?).ok()?)
    }

    pub(crate) fn add_search(&mut self, executable: &Path) -> Result<()> {
        let script = crate::mcpfs::search::script(executable, self, &self.bytes)?;
        self.bytes.charge(b"text/x-shellscript".len())?;
        self.add_node(
            ROOT,
            "search".into(),
            Entry {
                kind: Kind::Search(script.into()),
                attrs: BTreeMap::from([(MIME, b"text/x-shellscript".to_vec())]),
                size: 0,
            },
        )?;
        self.nodes[0].sort_children();
        Ok(())
    }
}

#[cfg(test)]
impl Default for Paths {
    fn default() -> Self {
        Self::for_mount(1, false).unwrap().pop().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_are_unique_and_confined() {
        assert_eq!(uri_path("foo://a/b/c"), ["foo", "a", "b", "c"]);
        let uris = [
            "x://a/b",
            "x:a/b",
            "x:///a/b",
            "x://a//b",
            "x://a/b/",
            "x://a/b?q/a",
            "x://a/b%3Fq/a",
            "x://a/b#q/a",
            "x://a/../b",
            "x://a/%2E%2E/b",
            "x://a/~empty/b",
            "x://a/雪",
            "raw",
            "x://a/./b",
        ];
        let paths: BTreeSet<_> = uris.iter().map(|s| uri_path(s)).collect();
        assert_eq!(paths.len(), uris.len());
        for p in paths.into_iter().flatten() {
            assert!(!["", ".", ".."].contains(&p.as_str()) && !p.contains('/'));
        }
        assert!(component(&"x".repeat(300)).len() <= 255);
        assert!(uri_path(&format!("x://{}", "abc/".repeat(1500))).len() <= 2);
        assert_eq!(component("a/b"), "a%2Fb");
    }

    #[test]
    fn prefix_collisions_keep_both_files() {
        let mut paths = Paths::default();
        for u in ["foo://a/b/c", "foo://a/b", "foo://a/b/~value"] {
            add_resource(&mut paths, u, Entry::resource(u, &json!({}))).unwrap();
        }
        let tree = Tree::build(paths).unwrap();
        let mut n = tree.node(ROOT).unwrap();
        for segment in ["resources", "foo", "a", "b"] {
            n = tree.node(n.child(segment).unwrap()).unwrap();
        }
        assert_eq!(
            n.children
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["%7Evalue", "c", "~value"]
        );
    }

    #[test]
    fn bounded_names_preserve_the_encoded_component_and_original_uri_hashes() {
        let name = "á.".repeat(90);
        let encoded = "%C3%A1.".repeat(90);
        assert_eq!(
            component(&name),
            format!(
                "~sha256-{}",
                crate::mcpfs::hex(&Sha256::digest(encoded.as_bytes()))
            )
        );
        let uri = format!("docs://library/{}?revision=one", "section/".repeat(390));
        assert_eq!(
            uri_path(&uri),
            [
                "docs".to_owned(),
                format!(
                    "~uri-{}",
                    crate::mcpfs::hex(&Sha256::digest(uri.as_bytes()))
                )
            ]
        );
    }

    #[test]
    fn generated_tool_and_search_script_draw_from_the_catalog_budget() {
        let mut paths = Paths::default();
        let budget = paths.bytes.clone();
        let helper = Path::new("mcpfs");
        let name = "lookup";
        let desc = json!({"inputSchema": {"type": "object"}, "description": "Find a record"});
        let entry = paths.tool_entry(name, &desc, helper).unwrap();
        let Kind::Tool(tool) = &entry.kind else {
            unreachable!()
        };
        let tool_bytes = tool.script.len() + entry.attrs.values().map(Vec::len).sum::<usize>();
        let before = budget.remaining();
        paths
            .insert(vec!["tools".into(), name.into()], entry)
            .unwrap();
        assert!(before - budget.remaining() >= tool_bytes);

        let tree = Tree::build(paths).unwrap();
        let expected =
            crate::mcpfs::search::script(helper, &tree, &CatalogBudget::default()).unwrap();
        // Leave the actual mount budget one byte short of its generated index.
        budget
            .charge(budget.remaining() - (expected.len() - 1))
            .unwrap();
        assert!(crate::mcpfs::search::script(helper, &tree, &tree.bytes).is_err());
        let exact = CatalogBudget::with_limit(expected.len());
        assert_eq!(
            crate::mcpfs::search::script(helper, &tree, &exact).unwrap(),
            expected
        );
        assert_eq!(exact.remaining(), 0);
    }

    fn inode_at(tree: &Tree, path: &str) -> u64 {
        path.split('/').fold(ROOT, |ino, part| {
            tree.node(ino).unwrap().child(part).unwrap()
        })
    }

    #[test]
    fn native_skill_file_keeps_one_inode_across_prefix_relocation() {
        let mut paths = Paths::default();
        let dir = "repo://manual";
        let file = "repo://manual/SKILL.md";
        let child = "repo://manual/SKILL.md/revision";
        let directory = Entry::resource(dir, &json!({"mimeType": "inode/directory"}));
        add_skill_file(&mut paths, dir, directory).unwrap();
        // The ordinary catalog has a child below the file. The skill view
        // has no such child, so only the ordinary path moves under ~value.
        add_resource(&mut paths, file, Entry::resource(file, &Value::Null)).unwrap();
        add_resource(&mut paths, child, Entry::resource(child, &Value::Null)).unwrap();
        add_skill_file(
            &mut paths,
            file,
            Entry::resource(file, &json!({"size": 42})),
        )
        .unwrap();
        let mut tree = Tree::build(paths).unwrap();
        let resource_path = "resources/repo/manual/SKILL.md/~value";
        let skill_path = "skills/~scheme/repo/manual/SKILL.md";
        let ino = inode_at(&tree, resource_path);
        assert_eq!(ino, inode_at(&tree, skill_path));
        assert_eq!(tree.node(ino).unwrap().nlink, 2);
        assert_eq!(tree.node(ino).unwrap().entry.size, 42);
        let dir1 = inode_at(&tree, "resources/repo/manual");
        let dir2 = inode_at(&tree, "skills/~scheme/repo/manual");
        assert_ne!(dir1, dir2);
        assert_ne!(
            tree.node(dir1).unwrap().parent,
            tree.node(dir2).unwrap().parent
        );

        tree.add_search(Path::new("mcpfs")).unwrap();
        let Kind::Search(index) = &tree.node(inode_at(&tree, "search")).unwrap().entry.kind else {
            unreachable!()
        };
        let index = std::str::from_utf8(index).unwrap();
        for path in [resource_path, skill_path] {
            assert!(index.contains(&format!("#[\"{path}\",")));
        }
    }

    #[test]
    fn native_skill_projections_reserve_once_per_distinct_path() {
        let uri = "repo://manual/SKILL.md";
        // Root and search, then resources/repo/manual/SKILL.md (5) and
        // skills/~scheme/repo/manual/SKILL.md (6), including prefix reserves.
        for (limit, fits) in [(12, false), (13, true)] {
            let mut paths = Paths::with_limit(1, false, limit).unwrap().pop().unwrap();
            let result = add_skill_file(&mut paths, uri, Entry::resource(uri, &json!({})));
            assert_eq!(result.is_ok(), fits);
            if fits {
                let updated = Entry::resource(uri, &json!({"size": 42}));
                add_skill_file(&mut paths, uri, updated).unwrap();
                assert_eq!(paths.paths.len(), 2);
                assert_eq!(paths.entries.len(), 1);
                assert_eq!(paths.entries[0].size, 42);
                assert_eq!(*paths.remaining.lock().unwrap(), 0);
            }
        }
    }

    #[test]
    fn concurrent_server_catalogs_draw_from_one_mount_limit() {
        // Two backend roots, a mount root, search, and room for just one
        // two-component path in both the server-specific and merged views.
        assert!(Paths::with_limit(2, true, 3).is_err());
        let servers = Paths::with_limit(2, true, 4 + 2 * (2 + 1)).unwrap();
        std::thread::scope(|scope| {
            let workers: Vec<_> = servers
                .into_iter()
                .map(|mut paths| {
                    scope.spawn(move || {
                        paths.insert(vec!["tools".into(), "read".into()], Entry::default())
                    })
                })
                .collect();
            let accepted = workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(Result::is_ok)
                .count();
            assert_eq!(accepted, 1);
        });
    }

    #[test]
    fn reservations_cover_prefix_files_collisions_and_all_named_links() {
        // The two plain resource paths reserve 8 + 10 units per server. The
        // skill and resource views of the skill file reserve a further 8 + 10.
        let limit = 4 + 2 * (8 + 10 + 8 + 10);
        let servers = Paths::with_limit(2, true, limit).unwrap();
        let mut trees = Vec::new();
        for (mut paths, name) in servers.into_iter().zip(["alpha", "tools"]) {
            for uri in [
                "notes://shared",
                "notes://shared/guide",
                "skill://guide/SKILL.md",
            ] {
                add_resource(&mut paths, uri, Entry::resource(uri, &json!({}))).unwrap();
            }
            trees.push((name.into(), Tree::build(paths).unwrap()));
        }
        let mut tree = Tree::merge(trees).unwrap();
        tree.add_search(Path::new("mcpfs")).unwrap();
        let occurrences = 1 + tree
            .nodes
            .iter()
            .map(|node| node.children.len())
            .sum::<usize>();
        assert!(occurrences > tree.nodes.len()); // Hard links are charged as well.
        assert!(occurrences <= limit);
        let lookup = |path| inode_at(&tree, path);
        assert_eq!(
            lookup("resources/notes/shared/alpha:~value"),
            lookup("alpha/resources/notes/shared/~value")
        );
        assert_eq!(
            lookup("skills/tools:guide/SKILL.md"),
            lookup("~server-tools/skills/guide/SKILL.md")
        );
        let alpha = lookup("alpha/skills/guide/SKILL.md");
        let other = lookup("~server-tools/skills/guide/SKILL.md");
        assert_eq!(alpha, lookup("alpha/resources/skill/guide/SKILL.md"));
        assert_eq!(
            other,
            lookup("~server-tools/resources/skill/guide/SKILL.md")
        );
        assert_ne!(alpha, other);
        // Both server paths plus the merged resources and skills links.
        assert_eq!(tree.node(alpha).unwrap().nlink, 4);
        assert_eq!(tree.node(other).unwrap().nlink, 4);
        assert!(tree.node(lookup("search")).is_some());
    }
}
