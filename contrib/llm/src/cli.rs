//! The command line. Names, meanings and texts follow llm 0.38.

use bashkit::CommandContext;
use clap::{Args, Parser, Subcommand};
use serde_json::json;

use crate::error::{Failure, Result, fail, reason};
use crate::{Config, files, log, models, prompt, schema, template};

#[derive(Parser)]
#[command(
    name = "llm",
    version,
    about = "Access large language models from the command line",
    disable_help_subcommand = true,
    after_help = "Run a prompt:\n\n    llm 'Five names for a pet pelican'\n    \
                  cat file.py | llm -s 'Explain this code'\n\n\
                  All prompt options: llm prompt --help"
)]
struct Cli {
    #[command(subcommand)]
    command: Sub,
}

#[derive(Subcommand)]
enum Sub {
    /// Execute a prompt (the default command)
    Prompt(Box<PromptArgs>),
    /// Show logged prompts and replies
    Logs(LogsArgs),
    /// List models, or show and set the default one
    Models(ModelsArgs),
    /// Manage short names for models
    Aliases(AliasesArgs),
    /// Show stored prompt templates (make one with: llm --save NAME)
    Templates(TemplatesArgs),
    /// Convert the short schema notation to JSON Schema
    Schemas(SchemasArgs),
}

const COMMANDS: [&str; 6] = [
    "prompt",
    "logs",
    "models",
    "aliases",
    "templates",
    "schemas",
];

/// Commands of llm that this one does not have. Without this list they would
/// be sent to the model as a prompt.
const MISSING: [&str; 13] = [
    "chat",
    "collections",
    "embed",
    "embed-models",
    "embed-multi",
    "fragments",
    "install",
    "keys",
    "openai",
    "plugins",
    "similar",
    "tools",
    "uninstall",
];

#[derive(Args, Default)]
pub(crate) struct PromptArgs {
    /// The prompt. Text on standard input goes before it
    pub prompt: Option<String>,
    /// System prompt to use
    #[arg(short, long)]
    pub system: Option<String>,
    /// Model to use (also: LLM_MODEL)
    #[arg(short, long)]
    pub model: Option<String>,
    /// Use the first model whose name has all these strings
    #[arg(short, long, value_name = "TEXT")]
    pub query: Vec<String>,
    /// Attach a file, or - for standard input
    #[arg(short, long = "attachment", value_name = "PATH")]
    pub attachments: Vec<String>,
    /// Attach a file with an explicit mimetype
    #[arg(long = "at", alias = "attachment-type", num_args = 2, value_names = ["PATH", "MIMETYPE"], allow_hyphen_values = true)]
    pub typed_attachments: Vec<String>,
    /// Model option: temperature, max_tokens, reasoning_effort or verbosity
    #[arg(short, long = "option", num_args = 2, value_names = ["KEY", "VALUE"], allow_hyphen_values = true)]
    pub options: Vec<String>,
    /// Schema for the reply: short notation, JSON Schema or a file
    #[arg(long)]
    pub schema: Option<String>,
    /// Schema for several results
    #[arg(long, value_name = "SCHEMA", conflicts_with = "schema")]
    pub schema_multi: Option<String>,
    /// Add a text file to the prompt, or - for standard input
    #[arg(short, long = "fragment", value_name = "PATH")]
    pub fragments: Vec<String>,
    /// Add a text file to the system prompt
    #[arg(long = "sf", alias = "system-fragment", value_name = "PATH")]
    pub system_fragments: Vec<String>,
    /// Template to use
    #[arg(short, long)]
    pub template: Option<String>,
    /// Parameter for the template
    #[arg(short, long = "param", num_args = 2, value_names = ["NAME", "VALUE"], allow_hyphen_values = true)]
    pub params: Vec<String>,
    /// Do not stream output
    #[arg(long)]
    pub no_stream: bool,
    /// Do not log this prompt
    #[arg(short, long, conflicts_with = "log")]
    pub no_log: bool,
    /// Log this prompt even if logging is off
    #[arg(long)]
    pub log: bool,
    /// Do not show the model's reasoning on standard error
    #[arg(short = 'R', long)]
    pub hide_reasoning: bool,
    /// Continue the most recent conversation
    #[arg(short, long = "continue")]
    pub continue_: bool,
    /// Continue the conversation with this ID
    #[arg(long = "cid", alias = "conversation", value_name = "ID")]
    pub conversation: Option<String>,
    /// Save the prompt as a template with this name, and do not run it
    #[arg(long, value_name = "NAME")]
    pub save: Option<String>,
    /// Show token usage on standard error
    #[arg(short, long)]
    pub usage: bool,
    /// Print only the first fenced code block
    #[arg(short = 'x', long)]
    pub extract: bool,
    /// Print only the last fenced code block
    #[arg(long = "xl", alias = "extract-last")]
    pub extract_last: bool,
    /// Print the reply as JSON, in the format of: llm logs --json
    #[arg(long)]
    pub json: bool,
    // Known to people and models that use llm, so they get a reason instead of
    // "unexpected argument".
    #[arg(long, hide = true)]
    pub key: Option<String>,
    #[arg(short = 'T', long = "tool", hide = true)]
    pub tools: Vec<String>,
    #[arg(long, hide = true)]
    pub functions: Vec<String>,
}

#[derive(Args)]
struct LogsArgs {
    #[command(subcommand)]
    command: Option<LogsSub>,
    #[command(flatten)]
    list: LogsList,
}

#[derive(Subcommand)]
enum LogsSub {
    /// Show logged prompts and replies (the default)
    List(LogsList),
    /// Print the path of the log file
    Path,
    /// Turn logging on
    On,
    /// Turn logging off
    Off,
}

#[derive(Args)]
struct LogsList {
    /// Number of entries to show, 0 for all. Default 3, or all of a conversation
    #[arg(short = 'n', long)]
    count: Option<usize>,
    /// Only this model
    #[arg(short, long)]
    model: Option<String>,
    /// Only entries with this text
    #[arg(short, long)]
    query: Option<String>,
    /// Only the current conversation
    #[arg(short, long)]
    current: bool,
    /// Only the conversation with this ID
    #[arg(long = "cid", alias = "conversation", value_name = "ID")]
    conversation: Option<String>,
    /// Print only the last reply
    #[arg(short, long)]
    response: bool,
    /// Print only the first fenced code block of the last reply
    #[arg(short = 'x', long)]
    extract: bool,
    /// Print only the last fenced code block of the last reply
    #[arg(long = "xl", alias = "extract-last")]
    extract_last: bool,
    /// Include token usage
    #[arg(short, long)]
    usage: bool,
    /// Print as JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ModelsArgs {
    #[command(subcommand)]
    command: Option<ModelsSub>,
    #[command(flatten)]
    list: ModelsList,
}

#[derive(Subcommand)]
enum ModelsSub {
    /// List the models of the configured providers (the default)
    List(ModelsList),
    /// Show or set the default model
    Default { model: Option<String> },
}

#[derive(Args)]
struct ModelsList {
    /// Only models whose name has all these strings
    #[arg(short, long, value_name = "TEXT")]
    query: Vec<String>,
    /// Only models that support schemas
    #[arg(long)]
    schemas: bool,
    /// Print as JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct AliasesArgs {
    #[command(subcommand)]
    command: Option<AliasesSub>,
}

#[derive(Subcommand)]
enum AliasesSub {
    /// List aliases (the default)
    List,
    /// Set an alias
    Set { alias: String, model: String },
    /// Remove an alias
    Remove { alias: String },
}

#[derive(Args)]
struct TemplatesArgs {
    #[command(subcommand)]
    command: Option<TemplatesSub>,
}

#[derive(Subcommand)]
enum TemplatesSub {
    /// List templates (the default)
    List,
    /// Print a template
    Show { name: String },
    /// Print the path of the template directory
    Path,
}

#[derive(Args)]
struct SchemasArgs {
    #[command(subcommand)]
    command: SchemasSub,
}

#[derive(Subcommand)]
enum SchemasSub {
    /// Convert the short schema notation to JSON Schema
    Dsl {
        input: String,
        /// Wrap it as an array of these
        #[arg(long)]
        multi: bool,
    },
}

/// Write to standard error. A closed or full one does not stop the command.
pub(crate) async fn note(ctx: &CommandContext<'_>, text: &str) -> Result<()> {
    match ctx.stderr.write_all(text.as_bytes()).await {
        Err(bashkit::Error::Io(_)) => Ok(()),
        result => Ok(result?),
    }
}

async fn print(ctx: &CommandContext<'_>, text: &str) -> Result<()> {
    Ok(ctx.stdout.write_all(text.as_bytes()).await?)
}

pub(crate) async fn run(config: &Config, ctx: &CommandContext<'_>) -> Result<()> {
    let first = ctx.args.first().map(String::as_str);
    if let Some(name) = first.filter(|name| MISSING.contains(name)) {
        return Err(fail(match name {
            "keys" => "API keys are set by the host, there is nothing to configure here".into(),
            _ => format!("'llm {name}' is not available here, see: llm --help"),
        }));
    }
    let top = |arg: &str| COMMANDS.contains(&arg) || ["--help", "-h", "--version"].contains(&arg);
    let default = (!first.is_some_and(top)).then_some("prompt");
    let args = std::iter::once("llm")
        .chain(default)
        .chain(ctx.args.iter().map(String::as_str));
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => return print(ctx, &error.to_string()).await,
        Err(error) => {
            return Err(Failure::Message {
                text: error.to_string(),
                exit_code: 2,
            });
        }
    };
    match cli.command {
        Sub::Prompt(args) => prompt::run(config, ctx, *args).await,
        Sub::Logs(args) => logs(config, ctx, args).await,
        Sub::Models(args) => list_models(config, ctx, args).await,
        Sub::Aliases(args) => aliases(config, ctx, args).await,
        Sub::Templates(args) => templates(ctx, args).await,
        Sub::Schemas(SchemasArgs {
            command: SchemasSub::Dsl { input, multi },
        }) => {
            let mut value = schema::from_dsl(&input).map_err(fail)?;
            if multi {
                value = schema::multi(value);
            }
            print(ctx, &format!("{value:#}\n")).await
        }
    }
}

async fn logs(config: &Config, ctx: &CommandContext<'_>, args: LogsArgs) -> Result<()> {
    let list = match args.command {
        None => args.list,
        Some(LogsSub::List(list)) => list,
        Some(LogsSub::Path) => {
            return print(ctx, &format!("{}\n", log::path(ctx).display())).await;
        }
        Some(LogsSub::Off) => return files::write(ctx, &log::off_path(ctx), b"").await,
        Some(LogsSub::On) => {
            let path = log::off_path(ctx);
            if ctx.fs.exists(&path).await? {
                let removed = ctx.fs.remove(&path, false).await;
                removed.map_err(|error| fail(reason(&error)))?;
            }
            return Ok(());
        }
    };
    let mut entries = log::read(ctx).await?;
    let conversation = match list.conversation {
        None if list.current => entries.last().map(|entry| entry.conversation_id.clone()),
        id => id,
    };
    if let Some(id) = &conversation {
        entries.retain(|entry| entry.conversation_id == *id);
    }
    if let Some(name) = &list.model {
        let own = models::read_aliases(ctx).await?;
        let spec = config
            .resolve(name, &own)
            .map_or_else(|_| name.clone(), |model| model.spec());
        entries.retain(|entry| entry.model == spec);
    }
    if let Some(query) = list.query.map(|query| query.to_lowercase()) {
        entries.retain(|entry| {
            entry.prompt.to_lowercase().contains(&query)
                || entry.response.to_lowercase().contains(&query)
        });
    }
    if list.response || list.extract || list.extract_last {
        let entry = entries.last().ok_or_else(|| fail("No logged replies"))?;
        let mut text = entry.response.as_str();
        if list.extract || list.extract_last {
            text = log::fenced_block(text, list.extract_last).unwrap_or(text);
        }
        return print(ctx, &format!("{text}\n")).await;
    }
    let default = if conversation.is_some() { 0 } else { 3 };
    let count = match list.count.unwrap_or(default) {
        0 => entries.len(),
        count => count,
    };
    entries.drain(..entries.len().saturating_sub(count));
    if list.json {
        return Ok(ctx.stdout.write_all(&files::pretty(&entries)?).await?);
    }
    for entry in &entries {
        print(ctx, &markdown(entry, list.usage)).await?;
    }
    Ok(())
}

fn markdown(entry: &log::Entry, usage: bool) -> String {
    let mut out = format!(
        "# {}    conversation: {} id: {}\n\nModel: **{}**\n\n",
        entry.datetime_utc, entry.conversation_id, entry.id, entry.model
    );
    out.push_str(&format!("## Prompt\n\n{}\n\n", entry.prompt));
    if let Some(system) = &entry.system {
        out.push_str(&format!("## System\n\n{system}\n\n"));
    }
    if !entry.attachments.is_empty() {
        out.push_str("### Attachments\n\n");
        for attachment in &entry.attachments {
            out.push_str(&format!("- {} {}\n", attachment.mime, attachment.id));
        }
        out.push('\n');
    }
    out.push_str(&format!("## Response\n\n{}\n\n", entry.response));
    if usage {
        let usage = prompt::usage_text(entry.input_tokens, entry.output_tokens);
        out.push_str(&format!("## Token usage\n\n{usage}\n\n"));
    }
    out
}

async fn list_models(config: &Config, ctx: &CommandContext<'_>, args: ModelsArgs) -> Result<()> {
    let list = match args.command {
        None => args.list,
        Some(ModelsSub::List(list)) => list,
        Some(ModelsSub::Default { model: None }) => {
            let name = config.default_model(ctx).await?;
            return print(ctx, &format!("{name}\n")).await;
        }
        Some(ModelsSub::Default { model: Some(name) }) => {
            let own = models::read_aliases(ctx).await?;
            config.resolve(&name, &own).map_err(fail)?;
            let path = files::user_dir(ctx).join("default_model.txt");
            return files::write(ctx, &path, name.as_bytes()).await;
        }
    };
    let mut found = config.list();
    found.retain(|(spec, profile)| {
        has_all(spec, &list.query)
            && (!list.schemas || profile.as_ref().is_some_and(|p| p.structured_output))
    });
    if list.json {
        let rows: Vec<_> = found
            .iter()
            .map(|(spec, profile)| {
                json!({
                    "model_id": spec,
                    "name": profile.as_ref().map(|p| &p.name),
                    "attachments": profile.as_ref().map(|p| p.attachment),
                    "schemas": profile.as_ref().map(|p| p.structured_output),
                    "reasoning": profile.as_ref().map(|p| p.reasoning),
                })
            })
            .collect();
        return print(ctx, &format!("{:#}\n", json!(rows))).await;
    }
    let mut out = String::new();
    for (spec, profile) in &found {
        match profile {
            Some(profile) => out.push_str(&format!("{spec} ({})\n", profile.name)),
            None => out.push_str(&format!("{spec}\n")),
        }
    }
    if list.query.is_empty()
        && let Ok(default) = config.default_model(ctx).await
    {
        out.push_str(&format!("Default: {default}\n"));
    }
    print(ctx, &out).await
}

pub(crate) fn has_all(name: &str, queries: &[String]) -> bool {
    let name = name.to_lowercase();
    queries.iter().all(|q| name.contains(&q.to_lowercase()))
}

async fn aliases(config: &Config, ctx: &CommandContext<'_>, args: AliasesArgs) -> Result<()> {
    let mut own = models::read_aliases(ctx).await?;
    match args.command.unwrap_or(AliasesSub::List) {
        AliasesSub::List => {
            let mut out = String::new();
            for (alias, model) in own.iter().chain(&config.aliases) {
                out.push_str(&format!("{alias} : {model}\n"));
            }
            print(ctx, &out).await
        }
        AliasesSub::Set { alias, model } => {
            let spec = config.resolve(&model, &own).map_err(fail)?.spec();
            own.retain(|(name, _)| *name != alias);
            own.push((alias, spec));
            models::write_aliases(ctx, &own).await
        }
        AliasesSub::Remove { alias } => {
            let before = own.len();
            own.retain(|(name, _)| *name != alias);
            if own.len() == before {
                return Err(fail(format!("No such alias: {alias}")));
            }
            models::write_aliases(ctx, &own).await
        }
    }
}

async fn templates(ctx: &CommandContext<'_>, args: TemplatesArgs) -> Result<()> {
    let dir = template::dir(ctx);
    match args.command.unwrap_or(TemplatesSub::List) {
        TemplatesSub::Path => print(ctx, &format!("{}\n", dir.display())).await,
        TemplatesSub::Show { name } => {
            let text = template::text(ctx, &name).await?;
            print(ctx, &format!("{}\n", text.trim_end())).await
        }
        TemplatesSub::List => {
            if !ctx.fs.exists(&dir).await? {
                return Ok(());
            }
            let files = ctx.fs.read_dir(&dir).await;
            let files = files.map_err(|error| fail(reason(&error)))?;
            let mut names: Vec<String> = files
                .into_iter()
                .filter_map(|file| Some(file.name.strip_suffix(".yaml")?.to_string()))
                .collect();
            names.sort();
            let out: String = names.iter().map(|name| format!("{name}\n")).collect();
            print(ctx, &out).await
        }
    }
}
