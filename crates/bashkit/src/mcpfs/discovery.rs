//! Catalog discovery, resource reads and tool calls over an [`McpClient`].
//!
//! Ported from mcpfs `vfs/src/mcp.rs` (Apache-2.0, see the module docs) with
//! rmcp replaced by the raw JSON-RPC [`McpClient`]. Discovery order, limits,
//! skill manifest rules and tool result selection are unchanged so the
//! projected tree and printed output match mcpfs.

use crate::shared_sort::SharedSort as _;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::catalog_budget::CatalogBudget;
use super::client::{McpClient, McpError};
use super::tree::{
    DESCRIPTION, Entry, FRONTMATTER, Kind, MIME, NAME, Paths, Resource, Tree, add_resource,
    add_skill_file, component, uri_path,
};
use super::wire;

pub(crate) const LIST_SKILLS: &str = "skills/list";
pub(crate) const READ_DIRECTORY: &str = "resources/directory/read";
const SKILLS: &str = "io.modelcontextprotocol/skills";
/// Default for `McpLimits::{tool_timeout, resource_timeout}`: mcpfs starts
/// cancelling a resource read or tool call after five seconds.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// mcpfs bounds session startup (handshake + catalog) at 120 seconds.
pub(crate) const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(120);
/// Default resource TTL when the server gives none.
pub(crate) const TTL: Duration = Duration::from_secs(30);

/// One open MCP session: the client plus the server's `initialize` result.
pub(crate) struct Session {
    pub(crate) client: Arc<dyn McpClient>,
    capabilities: Value,
}

impl Session {
    pub(crate) async fn connect(client: Arc<dyn McpClient>) -> Result<Self> {
        let init = client.initialize().await.map_err(anyhow::Error::new)?;
        let capabilities = init
            .get("capabilities")
            .cloned()
            .context("missing server capabilities")?;
        Ok(Self {
            client,
            capabilities,
        })
    }
}

/// How a tool result is printed (mcpfs `RUN` return values).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolStatus {
    Json,
    Error,
    Text,
}

/// Selected tool output: compact JSON, or a JSON string for verbatim text.
pub(crate) struct ToolOutput {
    pub(crate) bytes: Vec<u8>,
    pub(crate) status: ToolStatus,
}

/// Bytes of one `resources/read`.
#[derive(Clone)]
pub(crate) struct Data {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) ttl: Duration,
}

async fn request(session: &Session, method: &str, params: Value) -> Result<Value, McpError> {
    session.client.request(method, params).await
}

/// Time a client gets after its deadline to tell the server and return.
const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// A request with a deadline. The client enforces it so that it can cancel the
/// request on the server; the outer timeout covers clients that do not.
/// THREAT[TM-MCP-004].
pub(super) async fn request_within(
    session: &Session,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, McpError> {
    crate::time_compat::timeout(
        timeout.saturating_add(CANCEL_GRACE),
        session.client.request_with_timeout(method, params, timeout),
    )
    .await
    .unwrap_or(Err(McpError::Timeout))
}

async fn list(
    session: &Session,
    method: &str,
    field: &str,
    directory: Option<&str>,
    budget: &CatalogBudget,
) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen = HashSet::new();
    loop {
        let first = cursor.is_none();
        let mut params = json!({});
        if let Some(cursor) = cursor.take() {
            params["cursor"] = json!(cursor);
        }
        if let Some(uri) = directory {
            params["uri"] = json!(uri);
        }
        let mut page = match request(session, method, params).await {
            // Some template-only servers implement resources/read without an enumerable list.
            Err(e) if first && method == "resources/list" && e.is_method_not_found() => {
                return Ok(entries);
            }
            result => result?,
        };
        let Some(Value::Array(mut batch)) = page.get_mut(field).map(Value::take) else {
            bail!("{method} omitted {field}");
        };
        ensure!(
            entries.len().saturating_add(batch.len()) <= 100_000,
            "{method} exceeds 100,000 entries"
        );
        let next = match page.get_mut("nextCursor").map(Value::take) {
            Some(Value::String(cursor)) => Some(cursor),
            _ => None,
        };
        budget
            .charge_page(&batch, next.as_ref())
            .with_context(|| format!("admitting {method} page"))?;
        entries.append(&mut batch);
        let Some(next) = next else {
            return Ok(entries);
        };
        ensure!(
            seen.len() < 4096 && seen.insert(next.clone()),
            "invalid pagination in {method}"
        );
        cursor = Some(next);
    }
}

fn catalog_resource<'a>(paths: &'a Paths, uri: &str) -> Option<&'a Entry> {
    let mut path = vec!["resources".into()];
    path.extend(uri_path(uri));
    paths.get(&path)
}

struct SkillFile<'a> {
    descriptor: &'a Value,
    integrity: Option<(&'a str, u64)>,
    frontmatter: Option<&'a Value>,
    dynamic: bool,
}

#[derive(Default)]
struct SkillManifests<'a> {
    files: HashMap<&'a str, SkillFile<'a>>,
    dynamic_roots: Vec<&'a str>,
}

impl<'a> SkillManifests<'a> {
    // Borrow the decoded catalog until projection. No URI, digest, or metadata
    // payload is copied while validating repeated declarations.
    fn register(
        &mut self,
        uri: &'a str,
        descriptor: &'a Value,
        integrity: Option<(&'a str, u64)>,
        budget: &CatalogBudget,
    ) -> Result<&mut SkillFile<'a>> {
        match self.files.entry(uri) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                budget.charge(2 * size_of::<(&str, SkillFile<'_>)>())?;
                Ok(slot.insert(SkillFile {
                    descriptor,
                    integrity,
                    frontmatter: None,
                    dynamic: false,
                }))
            }
            std::collections::hash_map::Entry::Occupied(slot) => {
                let file = slot.into_mut();
                if let Some(integrity) = integrity {
                    ensure!(
                        file.integrity.is_none_or(|previous| previous == integrity),
                        "conflicting skill manifests for {uri}"
                    );
                    if file.integrity.is_none() {
                        file.descriptor = descriptor;
                        file.integrity = Some(integrity);
                    }
                }
                Ok(file)
            }
        }
    }

    fn collect(skills: &'a [Value], budget: &CatalogBudget) -> Result<Self> {
        let mut result = Self::default();
        for skill in skills {
            let uri = skill["uri"].as_str().context("skill missing entry URI")?;
            let root = uri
                .strip_suffix("/SKILL.md")
                .context("skill entry must end in /SKILL.md")?;
            ensure!(
                root.contains(':') && !root.ends_with('/'),
                "invalid skill URI"
            );
            match skill.get("resources") {
                Some(Value::Array(files)) => {
                    let mut has_entry = false;
                    // Slicing the validated entry URI keeps its trailing slash
                    // in the prefix and distinguishes sibling skills.
                    let prefix = &uri[..root.len() + 1];
                    for file in files {
                        let file_uri = file["uri"]
                            .as_str()
                            .context("skill manifest missing file URI")?;
                        ensure!(file_uri.starts_with(prefix), "skill file outside {root}");
                        let digest = file["digest"].as_str().context("missing sha256 digest")?;
                        let hash = digest
                            .strip_prefix("sha256:")
                            .context("missing sha256 digest")?;
                        let size = file["size"].as_u64().context("missing skill file size")?;
                        ensure!(
                            hash.len() == 64
                                && hash
                                    .bytes()
                                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
                            "invalid skill digest"
                        );
                        result.register(file_uri, file, Some((digest, size)), budget)?;
                        has_entry |= file_uri == uri;
                    }
                    ensure!(has_entry, "skill manifest omits {uri}");
                }
                Some(Value::String(mode)) if mode == "dynamic" => {
                    let file = result.register(uri, &Value::Null, None, budget)?;
                    if !file.dynamic {
                        file.dynamic = true;
                        budget.charge(2 * size_of::<&str>())?;
                        result.dynamic_roots.push(root);
                    }
                }
                _ => bail!("invalid skill file manifest for {uri}"),
            }
            // Only the skill declaring this entry supplies its frontmatter.
            if let Some(file) = result.files.get_mut(uri) {
                file.frontmatter = Some(&skill["frontmatter"]);
            }
        }
        Ok(result)
    }
}

fn project_skill_file(
    paths: &mut Paths,
    uri: &str,
    file: SkillFile<'_>,
    directory_entry: Option<Entry>,
) -> Result<()> {
    let catalog_entry = catalog_resource(paths, uri);
    let mut entry = match (directory_entry, catalog_entry) {
        (Some(mut listed), Some(existing)) => {
            for (key, bytes) in &existing.attrs {
                listed.attrs.entry(key).or_insert_with(|| bytes.clone());
            }
            listed
        }
        (Some(listed), None) => listed,
        (None, Some(existing)) => existing.clone(),
        (None, None) => Entry::resource(uri, file.descriptor),
    };
    // Directory listings and resource catalogs may omit the file's advertised
    // display metadata. A supporting declaration can supply the missing fields.
    for (field, attr) in [
        ("name", NAME),
        ("description", DESCRIPTION),
        ("mimeType", MIME),
    ] {
        if let Some(text) = file.descriptor[field].as_str() {
            entry
                .attrs
                .entry(attr)
                .or_insert_with(|| text.as_bytes().to_vec());
        }
    }
    if let Some((digest, size)) = file.integrity {
        entry
            .attrs
            .insert("user.mcp.digest", digest.as_bytes().to_vec());
        entry.size = size;
    }
    entry.kind = Kind::Resource(Resource {
        uri: uri.into(),
        digest: file.integrity.map(|(digest, _)| digest.to_owned()),
        expected_size: file.integrity.map(|(_, size)| size),
    });
    if let Some(frontmatter) = file.frontmatter {
        entry.attrs.insert(MIME, b"text/markdown".to_vec());
        entry
            .attrs
            .insert(FRONTMATTER, paths.json_bytes(frontmatter)?);
    }
    add_skill_file(paths, uri, entry)
}

async fn add_skills(
    session: &Session,
    paths: &mut Paths,
    skills: &[Value],
    directory_read: bool,
) -> Result<()> {
    let SkillManifests {
        mut files,
        dynamic_roots,
    } = SkillManifests::collect(skills, &paths.bytes)?;
    if directory_read {
        let mut listed = HashSet::new();
        for root in dynamic_roots {
            read_skill_tree(session, paths, root, &mut listed, &mut files).await?;
        }
    }
    // HashMap order is arbitrary; project in URI order so inode numbering is
    // deterministic (the tree itself is sorted either way).
    let mut files: Vec<_> = files.into_iter().collect();
    files.shared_sort_by(|a, b| a.0.cmp(b.0));
    for (uri, file) in files {
        project_skill_file(paths, uri, file, None)?;
    }
    Ok(())
}

async fn read_skill_tree(
    session: &Session,
    paths: &mut Paths,
    root: &str,
    listed: &mut HashSet<String>,
    manifests: &mut HashMap<&str, SkillFile<'_>>,
) -> Result<()> {
    const CONCURRENT_DIRECTORIES: usize = 8;
    let uri_storage = |uri: &str| size_of::<String>().saturating_add(uri.len());
    paths.bytes.charge(uri_storage(root).saturating_mul(2))?;
    let mut dirs = vec![root.to_owned()];
    let mut seen = HashSet::from([root.to_owned()]);
    while !dirs.is_empty() {
        let mut batch_dirs = Vec::new();
        while batch_dirs.len() < CONCURRENT_DIRECTORIES
            && let Some(dir) = dirs.pop()
        {
            // Overlapping dynamic roots may reach the same directory. Its
            // children and their manifests should be projected only once.
            if listed.contains(&dir) {
                continue;
            }
            paths.bytes.charge(uri_storage(&dir))?;
            listed.insert(dir.clone());
            batch_dirs.push(dir);
        }
        // Apply each batch in request order, independent of response order.
        let budget = paths.bytes.clone();
        let replies = futures_util::future::join_all(
            batch_dirs
                .iter()
                .map(|dir| list(session, READ_DIRECTORY, "resources", Some(dir), &budget)),
        )
        .await;
        for (dir, entries) in batch_dirs.into_iter().zip(replies) {
            let entries = entries?;
            let prefix = format!("{dir}/");
            for desc in entries {
                let uri = desc["uri"]
                    .as_str()
                    .context("directory child missing URI")?;
                let child = uri
                    .strip_prefix(&prefix)
                    .context("directory returned unrelated URI")?;
                ensure!(
                    !child.is_empty() && !child.contains('/'),
                    "expected a direct directory child"
                );
                ensure!(seen.len() <= 100_000, "oversized skill directory");
                if seen.contains(uri) {
                    continue;
                }
                paths.bytes.charge(uri_storage(uri))?;
                seen.insert(uri.to_owned());
                let entry = Entry::resource(uri, &desc);
                if matches!(entry.kind, Kind::Directory) {
                    paths.bytes.charge(uri_storage(uri))?;
                    dirs.push(uri.to_owned());
                }
                match manifests.remove(uri) {
                    Some(file) => project_skill_file(paths, uri, file, Some(entry))?,
                    None => add_skill_file(paths, uri, entry)?,
                }
            }
        }
    }
    Ok(())
}

/// Snapshot enumerable names and optionally include concrete URIs from resource templates.
pub(crate) async fn catalog(
    session: &Session,
    extra: &[String],
    helper: &Path,
    mut paths: Paths,
) -> Result<Tree> {
    let caps = &session.capabilities;
    let skill_settings = caps
        .get("extensions")
        .and_then(|e| e.get(SKILLS))
        .filter(|v| !v.is_null());
    let budget = paths.bytes.clone();
    let discover = |supported: bool, method: &'static str, field: &'static str| {
        let budget = budget.clone();
        async move {
            if supported {
                list(session, method, field, None, &budget).await
            } else {
                Ok(Vec::new())
            }
        }
    };
    let supported = |name: &str| caps.get(name).is_some_and(|v| !v.is_null());
    let events = caps
        .get("extensions")
        .and_then(|e| e.get(super::events::EXTENSION))
        .is_some_and(|v| !v.is_null());
    let (resources, skills, tools, events) = futures_util::future::try_join4(
        discover(supported("resources"), "resources/list", "resources"),
        discover(skill_settings.is_some(), LIST_SKILLS, "skills"),
        discover(supported("tools"), "tools/list", "tools"),
        discover(events, super::events::LIST, "events"),
    )
    .await?;
    for uri in extra {
        add_resource(&mut paths, uri, Entry::resource(uri, &Value::Null))?;
    }
    for desc in resources {
        let uri = desc["uri"].as_str().context("resource missing URI")?;
        add_resource(&mut paths, uri, Entry::resource(uri, &desc))?;
    }
    let directory_read =
        skill_settings.and_then(|settings| settings["directoryRead"].as_bool()) == Some(true);
    add_skills(session, &mut paths, &skills, directory_read).await?;
    for desc in tools {
        let name = desc["name"].as_str().context("missing tool name")?;
        let entry = paths.tool_entry(name, &desc, helper)?;
        paths.insert(vec!["tools".into(), component(name)], entry)?;
    }
    super::events::project(&mut paths, &events, helper)?;
    Tree::build(paths)
}

/// Return original bytes for a single resource, or lossless JSON for a multipart reply.
pub(crate) async fn read(
    session: &Session,
    resource: &Resource,
    timeout: Duration,
) -> Result<Data> {
    let result = request_within(
        session,
        "resources/read",
        json!({"uri": resource.uri.as_str()}),
        timeout,
    )
    .await?;
    resource_data(&result, resource)
}

fn resource_data(result: &Value, resource: &Resource) -> Result<Data> {
    let complete = result
        .get("resultType")
        .and_then(Value::as_str)
        .is_none_or(|kind| kind == "complete");
    let ttl = if complete {
        result["ttlMs"]
            .as_u64()
            .map(Duration::from_millis)
            .unwrap_or(TTL)
    } else {
        Duration::ZERO
    };
    let contents = result["contents"]
        .as_array()
        .context("resources/read omitted contents")?;
    let bytes = if let [part] = contents.as_slice() {
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            text.as_bytes().to_vec()
        } else if let Some(blob) = part.get("blob").and_then(Value::as_str) {
            STANDARD.decode(blob)?
        } else {
            bail!("unsupported resource content")
        }
    } else {
        wire::resource_contents_list(&result["contents"])
    };
    if let Some(n) = resource.expected_size {
        ensure!(bytes.len() as u64 == n, "skill file size mismatch");
    }
    if let Some(hash) = resource.digest.as_deref() {
        let digest = super::hex(&Sha256::digest(&bytes));
        ensure!(
            format!("sha256:{digest}") == hash,
            "skill file digest mismatch"
        );
    }
    Ok(Data {
        bytes: bytes.into(),
        ttl,
    })
}

/// Perform one tool call and serialize the selected payload for the mount.
pub(crate) async fn call(
    session: &Session,
    name: &str,
    args: Map<String, Value>,
    timeout: Duration,
) -> Result<ToolOutput> {
    let result = request_within(
        session,
        "tools/call",
        json!({"name": name, "arguments": Value::Object(args)}),
        timeout,
    )
    .await?;
    ensure!(result.is_object(), "expected a tools/call result");
    // The stateless revision asks the client for input in the result.
    ensure!(
        result["resultType"] != "input_required",
        "the server asked for input, which mounted tools cannot give"
    );
    let content = result.get("content").cloned().unwrap_or(json!([]));
    let (bytes, status) = if result["isError"] == true {
        (wire::call_tool_result(&result), ToolStatus::Error)
    } else if let Some(value) = result.get("structuredContent") {
        (value.to_string().into_bytes(), ToolStatus::Json)
    } else if let Some([block]) = content.as_array().map(Vec::as_slice)
        && block["type"] == "text"
        && block.get("annotations").is_none_or(Value::is_null)
        && let Some(text) = block["text"].as_str()
    {
        (Value::from(text).to_string().into_bytes(), ToolStatus::Text)
    } else {
        (wire::content_list(&content), ToolStatus::Json)
    };
    Ok(ToolOutput { bytes, status })
}
