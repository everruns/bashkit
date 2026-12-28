//! `mcpfs` builtin: the in-process stand-in for the mcpfs guest helper.
//!
//! Generated tool and search scripts end in `exec "$driver" invoke "$0" ...`
//! and `exec 'mcpfs' search "$0" "$@"`. Upstream, the helper sends the JSON
//! arguments to the daemon over an ioctl keyed by inode. Here the builtin
//! resolves the script path through this `Bash`'s filesystem (cwd, symlinks)
//! and its MCP mount table, then calls the tool directly. Same subcommands,
//! same usage text, same output and exit status as the helper.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use super::Registry;
use super::discovery::{self, ToolOutput, ToolStatus};
use super::events::{Follow, Options};
use super::fs::{McpFs, Mounted};
use super::tree::{Kind, Node};
use crate::builtins::{Builtin, Context, resolve_path};
use crate::command::CommandIo;
use crate::error::{Error, Result};
use crate::interpreter::ExecResult;

const USAGE: &str = "\
mcpfs invoke TOOL_PATH [--pretty] [JSON_OBJECT | -]
mcpfs search SEARCH_SCRIPT [--tools] [--resources] [--skills] [--events] QUERY
mcpfs subscribe SUBSCRIBE_SCRIPT [--once] [--cursor VALUE] [--cursor-file PATH] -- JSON_OBJECT";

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
    fn streams_io(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let io = CommandIo::new(&ctx)?;
        let mut out = Out {
            stdout: Vec::new(),
            stderr: String::new(),
        };
        let exit_code = match self.run(&ctx, &io, &mut out).await {
            Ok(code) => code,
            Err(error) => match error.downcast::<Error>() {
                // Limits and cancellation end the script.
                Ok(fatal) if !matches!(fatal, Error::Io(_)) => return Err(fatal),
                Ok(error) => {
                    out.stderr.push_str(&format!("mcpfs: {error:#}\n"));
                    1
                }
                Err(error) => {
                    out.stderr.push_str(&format!("mcpfs: {error:#}\n"));
                    1
                }
            },
        };
        let result = ExecResult {
            stdout: out.stdout.into(),
            stderr: out.stderr.into(),
            exit_code,
            ..Default::default()
        };
        io.complete("mcpfs", result).await
    }

    fn llm_hint(&self) -> Option<&'static str> {
        Some(
            "mcpfs: MCP servers mounted as files (mcpfs layout). Find: <mount>/search QUERY; \
             list <mount>/tools; read a tool's manual with <tool> --help; call <tool> --name value \
             or pass a JSON object; cat resources/ and skills/ files. \
             Events: events/<type>/subscribe --help.",
        )
    }
}

impl Mcpfs {
    async fn run(&self, ctx: &Context<'_>, io: &CommandIo, out: &mut Out) -> anyhow::Result<i32> {
        if let [op, file, rest @ ..] = ctx.args
            && op == "subscribe"
        {
            return self.subscribe(ctx, file, rest, io).await;
        }
        let ok = self.run_buffered(ctx, out).await?;
        Ok(if ok { 0 } else { 1 })
    }

    async fn run_buffered(&self, ctx: &Context<'_>, out: &mut Out) -> anyhow::Result<bool> {
        match ctx.args {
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
        let target = self.target(ctx, file, "tool").await?;
        let (mounted, fs) = (&target.mounted, &target.fs);
        let node = target.node();
        // THREAT[TM-MCP-010]: only tool nodes of this instance's mounts can be
        // invoked; any other path is an error.
        let Kind::Tool(tool) = &node.entry.kind else {
            anyhow::bail!("{}: not a mounted MCP tool", target.path.display());
        };
        let input = read_input(ctx, args).await?;
        let arguments: Map<String, Value> = serde_json::from_slice(&input)?;
        let backend = &mounted.backends[node.server];
        let server = fs.server_name(node.server).to_string();
        let mount = target.mount.to_string_lossy().into_owned();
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
        // THREAT[TM-MCP-004]: min(mount's tool timeout, exec deadline).
        let limit = fs.limits().tool_timeout;
        let timeout = ctx
            .remaining_deadline()
            .map_or(limit, |left| left.min(limit));
        let result = discovery::call(&backend.session, &tool.name, arguments, timeout).await;
        // A failed tool call may also have changed remote state.
        backend.clear_cache();
        let mut output = result.unwrap_or_else(|error| error_output(&error.to_string()));
        if !self.registry.after_call.is_empty() {
            output = self.after_call(mount, server, tool.name.clone(), output)?;
        }
        write_result(&output.bytes, pretty, output.status, &mut out.stdout)
    }

    /// `mcpfs subscribe SCRIPT [OPTIONS] -- ARGUMENTS`; see `events/`.
    async fn subscribe(
        &self,
        ctx: &Context<'_>,
        file: &str,
        args: &[String],
        io: &CommandIo,
    ) -> anyhow::Result<i32> {
        let (options, args) = Options::parse(args)?;
        let target = self.target(ctx, file, "event").await?;
        let node = target.node();
        // THREAT[TM-MCP-010]: as for tools.
        let Kind::Subscribe(event) = &node.entry.kind else {
            anyhow::bail!("{}: not a mounted MCP event", target.path.display());
        };
        let arguments = serde_json::from_slice(&read_input(ctx, args).await?)?;
        // Host gate: subscribing reaches the server like a tool call does. A
        // tool name cannot contain a slash, so a rule for tools never matches
        // an event by accident. THREAT[TM-MCP-011].
        let arguments = crate::hooks::fire_with_reason(
            &self.registry.before_call,
            crate::hooks::McpCallEvent {
                mount: target.mount.to_string_lossy().into_owned(),
                server: target.fs.server_name(node.server).to_string(),
                tool: format!("events/{}", event.name),
                arguments,
            },
        )
        .map_err(|reason| anyhow::anyhow!("cancelled by before_mcp_call hook: {reason}"))?
        .arguments;
        let file = match options.cursor_file() {
            Some(file) => {
                let path = resolve_path(ctx.cwd, file);
                // The file is replaced, not a link to it.
                Some(
                    crate::fs::canonicalize(&*ctx.fs, &path)
                        .await
                        .unwrap_or(path),
                )
            }
            None => None,
        };
        let code = Follow {
            session: &target.mounted.backends[node.server].session,
            event,
            arguments,
            options,
            file,
            fs: ctx.fs.clone(),
            stdout: &io.stdout,
            stderr: &io.stderr,
            timer: ctx.timer(),
            request_timeout: target.fs.limits().tool_timeout,
        }
        .run()
        .await?;
        Ok(code)
    }

    /// The mounted script at `file`.
    async fn target(&self, ctx: &Context<'_>, file: &str, what: &str) -> anyhow::Result<Target> {
        let path = resolve_path(ctx.cwd, file);
        // Follow symlinks so a linked or PATH-resolved script still maps to
        // its mount (the helper resolved by inode).
        let path = crate::fs::canonicalize(&*ctx.fs, &path)
            .await
            .unwrap_or(path);
        let (mount, fs, rel) = self
            .registry
            .find(&path)
            .ok_or_else(|| anyhow::anyhow!("{}: not a mounted MCP {what}", path.display()))?;
        let mounted = fs.mounted().await?;
        let ino = super::fs::McpFs::lookup(&mounted.tree, &rel)
            .ok_or_else(|| anyhow::anyhow!("{}: No such file or directory", path.display()))?;
        Ok(Target {
            path,
            mount,
            fs,
            mounted,
            ino,
        })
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

/// A generated script of one mount.
struct Target {
    path: PathBuf,
    mount: PathBuf,
    fs: Arc<McpFs>,
    mounted: Arc<Mounted>,
    ino: u64,
}

impl Target {
    fn node(&self) -> &Node {
        self.mounted.tree.node(self.ino).expect("inode from tree")
    }
}

/// The JSON arguments; reads stdin only when `args` ask for it.
async fn read_input(ctx: &Context<'_>, args: &[String]) -> anyhow::Result<Vec<u8>> {
    if super::tool::reads_stdin(args) {
        let stdin = ctx.stdin_to_end().await?;
        super::tool::input(args, stdin.as_bytes())
    } else {
        super::tool::input(args, &[])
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
