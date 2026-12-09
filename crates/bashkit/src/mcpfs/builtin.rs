//! `mcpfs` builtin: the in-process stand-in for the mcpfs guest helper.
//!
//! Generated tool and search scripts end in `exec "$driver" invoke "$0" ...`
//! and `exec 'mcpfs' search "$0" "$@"`. Upstream, the helper sends the JSON
//! arguments to the daemon over an ioctl keyed by inode. Here the builtin
//! resolves the script path through this `Bash`'s filesystem (cwd, symlinks)
//! and its MCP mount table, then calls the tool directly. Same subcommands,
//! same usage text, same output and exit status as the helper.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use super::Registry;
use super::discovery::{self, ToolOutput, ToolStatus};
use super::tree::Kind;
use crate::builtins::{Builtin, Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;

const USAGE: &str = "\
mcpfs invoke TOOL_PATH [--pretty] [JSON_OBJECT | -]
mcpfs search SEARCH_SCRIPT [--tools] [--resources] [--skills] QUERY";

/// The `mcpfs` command (feature `mcpfs`).
pub(crate) struct Mcpfs {
    registry: Arc<Registry>,
}

impl Mcpfs {
    pub(crate) fn new(registry: Arc<Registry>) -> Self {
        Self { registry }
    }
}

struct Out {
    stdout: Vec<u8>,
    stderr: String,
}

#[async_trait]
impl Builtin for Mcpfs {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let mut out = Out {
            stdout: Vec::new(),
            stderr: String::new(),
        };
        let ok = match self.run(&ctx, &mut out).await {
            Ok(ok) => ok,
            Err(error) => {
                out.stderr.push_str(&format!("mcpfs: {error:#}\n"));
                false
            }
        };
        Ok(ExecResult {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned().into(),
            stderr: out.stderr.into(),
            exit_code: if ok { 0 } else { 1 },
            ..Default::default()
        })
    }

    fn llm_hint(&self) -> Option<&'static str> {
        Some(
            "mcpfs: MCP servers mounted as files (mcpfs layout). Find: <mount>/search QUERY; \
             list <mount>/tools; read a tool's manual with <tool> --help; call <tool> --name value \
             or pass a JSON object; cat resources/ and skills/ files.",
        )
    }
}

impl Mcpfs {
    async fn run(&self, ctx: &Context<'_>, out: &mut Out) -> anyhow::Result<bool> {
        let args = ctx.args;
        match args {
            [op, file, rest @ ..] if op == "invoke" => self.invoke(ctx, file, rest, out).await,
            [op, file, rest @ ..] if op == "search" => {
                let path = resolve_path(ctx.cwd, file);
                let catalog = ctx
                    .fs
                    .read_file(&path)
                    .await
                    .map_err(|e| anyhow::anyhow!("opening mounted search script: {e}"))?;
                super::search::run(&catalog, rest, &mut out.stdout)
            }
            [flag] if flag == "--help" || flag == "-h" => {
                out.stdout.extend_from_slice(USAGE.as_bytes());
                out.stdout.push(b'\n');
                Ok(true)
            }
            _ => anyhow::bail!("{USAGE}"),
        }
    }

    async fn invoke(
        &self,
        ctx: &Context<'_>,
        file: &str,
        args: &[String],
        out: &mut Out,
    ) -> anyhow::Result<bool> {
        let (pretty, args) = match args {
            [flag, args @ ..] if flag == "--pretty" => (true, args),
            _ => (false, args),
        };
        let path = resolve_path(ctx.cwd, file);
        // Follow symlinks so a linked or PATH-resolved script still maps to
        // its mount (the helper resolved by inode).
        let path = crate::fs::canonicalize(&*ctx.fs, &path)
            .await
            .unwrap_or(path);
        let (mount, fs, rel) = self
            .registry
            .find(&path)
            .ok_or_else(|| anyhow::anyhow!("{}: not a mounted MCP tool", path.display()))?;
        let mounted = fs.mounted().await?;
        let ino = super::fs::McpFs::lookup(&mounted.tree, &rel)
            .ok_or_else(|| anyhow::anyhow!("{}: No such file or directory", path.display()))?;
        let node = mounted.tree.node(ino).expect("inode from tree");
        // THREAT[TM-MCP-010]: only tool nodes of this instance's mounts can be
        // invoked; any other path is an error.
        let Kind::Tool(tool) = &node.entry.kind else {
            anyhow::bail!("{}: not a mounted MCP tool", path.display());
        };
        let stdin = ctx.stdin.map(|s| s.as_bytes()).unwrap_or_default();
        let input = super::tool::input(args, stdin)?;
        let arguments: Map<String, Value> = serde_json::from_slice(&input)?;
        let backend = &mounted.backends[node.server];
        let server = fs.server_name(node.server).to_string();
        let mount = mount.to_string_lossy().into_owned();
        // Host gate: approve, deny or rewrite the call (`before_mcp_call`).
        let arguments = match crate::hooks::fire_with_reason(
            &self.registry.before_call,
            crate::hooks::McpCallEvent {
                mount: mount.clone(),
                server: server.clone(),
                tool: tool.name.clone(),
                arguments,
            },
        ) {
            Ok(event) => event.arguments,
            Err(reason) => {
                let output = error_output(&format!("cancelled by before_mcp_call hook: {reason}"));
                return write_result(&output.bytes, pretty, output.status, &mut out.stdout);
            }
        };
        // THREAT[TM-MCP-004]: min(mcpfs 5 s request timeout, exec deadline).
        let timeout = ctx
            .remaining_deadline()
            .map_or(discovery::REQUEST_TIMEOUT, |left| {
                left.min(discovery::REQUEST_TIMEOUT)
            });
        let result = tokio::time::timeout(
            timeout,
            discovery::call(&backend.session, &tool.name, arguments),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("request timed out")));
        // A failed tool call may also have changed remote state.
        backend.clear_cache();
        let mut output = result.unwrap_or_else(|error| error_output(&error.to_string()));
        if !self.registry.after_call.is_empty() {
            output = self.after_call(mount, server, tool.name.clone(), output)?;
        }
        write_result(&output.bytes, pretty, output.status, &mut out.stdout)
    }

    /// Run `after_mcp_call` hooks over a finished call.
    fn after_call(
        &self,
        mount: String,
        server: String,
        tool: String,
        output: ToolOutput,
    ) -> anyhow::Result<ToolOutput> {
        let text = output.status == ToolStatus::Text;
        let event = crate::hooks::McpCallResult {
            mount,
            server,
            tool,
            result: serde_json::from_slice(&output.bytes)?,
            is_error: output.status == ToolStatus::Error,
        };
        Ok(
            match crate::hooks::fire_with_reason(&self.registry.after_call, event) {
                Ok(event) => ToolOutput {
                    bytes: serde_json::to_vec(&event.result)?,
                    status: if event.is_error {
                        ToolStatus::Error
                    } else if text && event.result.is_string() {
                        ToolStatus::Text
                    } else {
                        ToolStatus::Json
                    },
                },
                Err(reason) => error_output(&format!("cancelled by after_mcp_call hook: {reason}")),
            },
        )
    }
}

fn error_output(message: &str) -> ToolOutput {
    ToolOutput {
        bytes: serde_json::to_vec(&serde_json::json!({"error": {"message": message}}))
            .unwrap_or_default(),
        status: ToolStatus::Error,
    }
}

/// Port of mcpfs `ioctl::write_result`.
fn write_result(
    bytes: &[u8],
    pretty: bool,
    status: ToolStatus,
    out: &mut Vec<u8>,
) -> anyhow::Result<bool> {
    use anyhow::Context as _;
    if status == ToolStatus::Text {
        let text: String = serde_json::from_slice(bytes).context("invalid text tool result")?;
        out.extend_from_slice(text.as_bytes());
        return Ok(true);
    }
    let success = status == ToolStatus::Json;
    if !pretty {
        // A daemon that reports status has already serialized compact JSON.
        out.extend_from_slice(bytes);
        out.push(b'\n');
        return Ok(success);
    }
    let result: Value = serde_json::from_slice(bytes).context("invalid tool result")?;
    serde_json::to_writer_pretty(&mut *out, &result)?;
    out.push(b'\n');
    Ok(success)
}
