//! `llm prompt`: collect the input, make one model call, write and log the reply.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use bashkit::CommandContext;
use bashkit::time::Instant;
use everruns_contracts::model_profiles::estimate_cost_usd;
use everruns_contracts::{
    CompletionOutcome, LlmCallConfig, LlmCompletionMetadata, LlmContentPart, LlmStreamEvent,
    Message, MessageRole, ReasoningEffort,
};
use futures_util::StreamExt;
use serde_json::Value;

use crate::cli::{PromptArgs, has_all, note};
use crate::error::{Failure, Result, fail, provider_failure, reason};
use crate::files::{self, Attachment, InputBudget};
use crate::models::{self, Model};
use crate::template::{self, Template};
use crate::{Config, LlmCall, LlmOutcome, log, schema};

/// Everything one call sends.
struct Request<'a> {
    model: Model<'a>,
    options: BTreeMap<String, Value>,
    system: Option<String>,
    prompt: String,
    attachments: Vec<Attachment>,
    schema: Option<Value>,
    history: Vec<log::Entry>,
    /// What the attachments of `history` may still add.
    budget: InputBudget,
}

impl Request<'_> {
    /// The schema, if the driver cannot enforce it. The model is then told to
    /// follow it, and the reply is checked.
    fn prompted_schema(&self) -> Option<&Value> {
        let Model { provider, id } = &self.model;
        self.schema.as_ref().filter(
            |_| matches!(provider.driver(), Ok(driver) if !driver.supports_response_format(id)),
        )
    }
}

pub(crate) async fn run(
    config: &Config,
    ctx: &CommandContext<'_>,
    mut args: PromptArgs,
) -> Result<()> {
    if args.key.is_some() {
        return Err(fail("--key is not supported, API keys are set by the host"));
    }
    if !args.tools.is_empty() || !args.functions.is_empty() {
        return Err(fail(
            "Tools are not supported, run commands in the shell and pipe their output to llm",
        ));
    }
    let mut budget = InputBudget::new(config.limits.max_input_bytes);
    if let Some(name) = args.save.take() {
        return save(ctx, &name, args, &mut budget).await;
    }
    let template = match &args.template {
        Some(name) => template::parse(name, &template::text(ctx, name).await?)?,
        None if !args.params.is_empty() => return Err(fail("-p needs a template, see -t")),
        None => Template::default(),
    };
    let extract_last = args.extract_last || template.extract_last;
    let extract = args.extract || template.extract || extract_last;

    let request = build(config, ctx, &args, template, &mut budget).await?;
    let prompted = request.prompted_schema();
    let quiet = extract || args.json || args.no_stream || request.schema.is_some();
    let mut reply = call(config, ctx, &request, !quiet, !args.hide_reasoning).await?;

    let mut mismatch = None;
    if let Some(schema) = prompted
        && matches!(
            reply.metadata.outcome(),
            CompletionOutcome::Complete | CompletionOutcome::Unknown
        )
    {
        match schema::checked(schema, &reply.text) {
            Ok(json) => reply.text = json,
            Err(reason) => mismatch = Some(reason),
        }
    }
    let entry = entry(&request, &reply);
    let off = !args.log && ctx.fs.exists(&log::off_path(ctx)).await?;
    if !args.no_log && !off {
        store(ctx, &request, &entry).await?;
    }
    if let Some(reason) = mismatch {
        return Err(fail(format!(
            "The reply does not match the schema: {reason} (see it with: llm logs -r)"
        )));
    }
    if args.json {
        ctx.stdout.write_all(&files::pretty(&[&entry])?).await?;
    } else if quiet {
        let mut text = reply.text.as_str();
        if extract {
            text = log::fenced_block(text, extract_last).unwrap_or(text);
        }
        ctx.stdout.write_all(format!("{text}\n").as_bytes()).await?;
    }
    if args.usage {
        let usage = usage_text(entry.input_tokens, entry.output_tokens);
        note(ctx, &format!("Token usage: {usage}\n")).await?;
    }
    match reply.metadata.outcome() {
        // A cut reply still prints, but a script must be able to notice it.
        CompletionOutcome::OutputLimit if request.schema.is_some() => Err(fail(
            "The reply was cut at the output token limit, so it is not valid JSON",
        )),
        CompletionOutcome::OutputLimit => {
            note(
                ctx,
                "Warning: the reply was cut at the output token limit\n",
            )
            .await
        }
        CompletionOutcome::Refused => Err(fail("The model declined this request")),
        CompletionOutcome::Failed | CompletionOutcome::Cancelled => {
            Err(fail("The provider stopped the reply early"))
        }
        _ => Ok(()),
    }
}

async fn save(
    ctx: &CommandContext<'_>,
    name: &str,
    args: PromptArgs,
    budget: &mut InputBudget,
) -> Result<()> {
    let options = pairs(args.options)
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    let schema_object = read_schema(ctx, &args.schema, &args.schema_multi, budget).await?;
    let input = String::from_utf8_lossy(&files::read_stdin(ctx, budget).await?).into_owned();
    let template = Template {
        name: None,
        model: args.model,
        prompt: Some(join_input(input, args.prompt)).filter(|p| !p.is_empty()),
        system: args.system,
        defaults: pairs(args.params)
            .map(|(name, value)| (name, Value::String(value)))
            .collect(),
        options,
        schema_object,
        fragments: args.fragments,
        system_fragments: args.system_fragments,
        attachments: args.attachments,
        extract: args.extract,
        extract_last: args.extract_last,
    };
    template::save(ctx, name, &template).await
}

fn pairs(words: Vec<String>) -> impl Iterator<Item = (String, String)> {
    let mut words = words.into_iter();
    std::iter::from_fn(move || Some((words.next()?, words.next()?)))
}

/// llm puts standard input before the prompt, with a space between.
fn join_input(input: String, prompt: Option<String>) -> String {
    match prompt {
        Some(prompt) if input.is_empty() => prompt,
        Some(prompt) => format!("{input} {prompt}"),
        None => input,
    }
}

async fn build<'a>(
    config: &'a Config,
    ctx: &CommandContext<'_>,
    args: &PromptArgs,
    template: Template,
    budget: &mut InputBudget,
) -> Result<Request<'a>> {
    let history = history(ctx, args).await?;

    let own = models::read_aliases(ctx).await?;
    let name = if let Some(name) = &args.model {
        name.clone()
    } else if !args.query.is_empty() {
        let mut names = config.list().into_iter().map(|(spec, _)| spec);
        names
            .find(|spec| has_all(spec, &args.query))
            .ok_or_else(|| fail(format!("No model found for: {}", args.query.join(" "))))?
    } else if let Some(name) = template.model.clone() {
        name
    } else if let Some(last) = history.last() {
        last.model.clone()
    } else if let Some(name) = ctx.env.get("LLM_MODEL").filter(|name| !name.is_empty()) {
        name.clone()
    } else {
        config.default_model(ctx).await?
    };
    let model = config.resolve(&name, &own).map_err(fail)?;

    // Attachments and fragments first: `-` in one of them takes standard input,
    // and the prompt then gets none, as in llm.
    let mut attachments = Vec::new();
    for name in template.attachments.iter().chain(&args.attachments) {
        attachments.push(Attachment::read(ctx, name, None, budget).await?);
    }
    for (name, mime) in pairs(args.typed_attachments.clone()) {
        attachments.push(Attachment::read(ctx, &name, Some(&mime), budget).await?);
    }
    let names = [template.fragments.as_slice(), &args.fragments].concat();
    let mut texts = files::read_fragments(ctx, &names, budget).await?;
    let names = [template.system_fragments.as_slice(), &args.system_fragments].concat();
    let mut systems = files::read_fragments(ctx, &names, budget).await?;

    let input = String::from_utf8_lossy(&files::read_stdin(ctx, budget).await?).into_owned();
    let mut prompt = join_input(input, args.prompt.clone());
    let mut system = args.system.clone();
    if args.template.is_some() {
        if template.uses_input() && prompt.is_empty() {
            return Err(fail("This template needs input, as a prompt or on stdin"));
        }
        let params: Vec<_> = pairs(args.params.clone()).collect();
        let (filled, template_system) =
            template.evaluate(&prompt, &params, config.limits.max_input_bytes)?;
        prompt = filled;
        system = system.or(template_system);
    }
    if !prompt.is_empty() {
        texts.push(prompt);
    }
    let prompt = texts.join("\n");
    if prompt.is_empty() && attachments.is_empty() {
        return Err(fail("No prompt, see: llm --help"));
    }
    systems.extend(system);
    let system = Some(systems.join("\n\n"))
        .filter(|system| !system.is_empty())
        // A continued conversation keeps its system prompt.
        .or_else(|| history.last().and_then(|entry| entry.system.clone()));

    let schema = match read_schema(ctx, &args.schema, &args.schema_multi, budget).await? {
        None => template.schema_object,
        schema => schema,
    };
    let mut options = template.options;
    options.extend(pairs(args.options.clone()).map(|(key, value)| (key, Value::String(value))));

    // Templates and arguments expand after the files were counted.
    let sizes = history.iter().map(|e| e.prompt.len() + e.response.len());
    let mut budget = InputBudget::new(config.limits.max_input_bytes);
    budget.take(
        sizes.sum::<usize>()
            + prompt.len()
            + system.as_ref().map_or(0, String::len)
            + attachments.iter().map(|a| a.content.len()).sum::<usize>(),
    )?;
    Ok(Request {
        model,
        options,
        system,
        prompt,
        attachments,
        schema,
        history,
        budget,
    })
}

/// Earlier entries of the conversation to continue.
async fn history(ctx: &CommandContext<'_>, args: &PromptArgs) -> Result<Vec<log::Entry>> {
    if !args.continue_ && args.conversation.is_none() {
        return Ok(Vec::new());
    }
    let mut entries = log::read(ctx).await?;
    let id = match &args.conversation {
        Some(id) => id.clone(),
        None => entries
            .last()
            .map(|entry| entry.conversation_id.clone())
            .ok_or_else(|| fail("No conversation to continue"))?,
    };
    entries.retain(|entry| entry.conversation_id == id);
    if entries.is_empty() {
        return Err(fail(format!("No conversation found with id={id}")));
    }
    Ok(entries)
}

async fn read_schema(
    ctx: &CommandContext<'_>,
    one: &Option<String>,
    many: &Option<String>,
    budget: &mut InputBudget,
) -> Result<Option<Value>> {
    let Some(text) = one.as_ref().or(many.as_ref()) else {
        return Ok(None);
    };
    let text = text.trim();
    let from_json = |json: &str| {
        serde_json::from_str::<Value>(json)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| fail("Invalid JSON schema"))
    };
    let value = if text.starts_with('{') {
        from_json(text)?
    } else if text.contains([' ', ',', '\n', ':']) {
        schema::from_dsl(text).map_err(fail)?
    } else if ctx
        .fs
        .exists(&bashkit::vfs_join(ctx.cwd, text))
        .await
        .unwrap_or(false)
    {
        let bytes = files::read_input(ctx, text, budget).await?;
        from_json(&String::from_utf8_lossy(&bytes))?
    } else {
        // One word: a file that is not there, or a schema with one field.
        return Err(fail(format!(
            "Invalid schema: no file {text}, and one field is written as '{text} str'"
        )));
    };
    Ok(Some(match many {
        Some(_) => schema::multi(value),
        None => value,
    }))
}

struct Reply {
    text: String,
    metadata: LlmCompletionMetadata,
    duration_ms: u64,
}

/// Reports the call to the host exactly once, also if the future is dropped
/// because the reader left or the execution was cancelled.
struct Report<'a> {
    config: &'a Config,
    call: LlmCall,
    started: Instant,
}

impl Drop for Report<'_> {
    fn drop(&mut self) {
        self.call.duration = self.started.elapsed();
        if let Some(observer) = &self.config.observer {
            observer(&self.call);
        }
    }
}

async fn call(
    config: &Config,
    ctx: &CommandContext<'_>,
    request: &Request<'_>,
    stream_output: bool,
    show_reasoning: bool,
) -> Result<Reply> {
    let call_config = call_config(config, request)?;
    let messages = messages(ctx, request).await?;
    let model = &request.model;

    // THREAT[TM-LLM-003]: a loop in a script must not spend without a bound.
    let limits = &config.limits;
    if let Some(max) = limits.max_total_tokens
        && config.tokens.load(Ordering::Relaxed) >= max
    {
        return Err(fail(format!("This shell has used its {max} model tokens")));
    }
    let max = limits.max_calls.unwrap_or(u64::MAX);
    let reserve = |calls| (calls < max).then_some(calls + 1);
    if config
        .calls
        .try_update(Ordering::Relaxed, Ordering::Relaxed, reserve)
        .is_err()
    {
        return Err(fail(format!("This shell has used its {max} model calls")));
    }

    let mut report = Report {
        config,
        call: LlmCall {
            provider: model.provider.id().to_string(),
            model: model.id.clone(),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            duration: Default::default(),
            outcome: LlmOutcome::Cancelled,
        },
        started: Instant::now(),
    };
    let output = Output {
        ctx,
        stream_output,
        show_reasoning,
        limit: limits.max_response_bytes,
    };
    let mut streamed = false;
    let receive = receive(request, messages, &call_config, &output, &mut streamed);
    let result = bashkit::time::timeout(limits.timeout, receive).await;
    let (failure, detail) = match result {
        Ok(Ok((text, metadata))) => {
            let input = total([
                metadata.prompt_tokens,
                metadata.cache_read_tokens,
                metadata.cache_creation_tokens,
            ]);
            let output = metadata.completion_tokens.map(u64::from);
            let used = input.unwrap_or(0) + output.unwrap_or(0);
            config.tokens.fetch_add(used, Ordering::Relaxed);
            report.call.input_tokens = input;
            report.call.output_tokens = output;
            report.call.cost_usd = metadata.provider_cost_usd.or_else(|| {
                estimate_cost_usd(
                    &model.provider.driver_id(),
                    &model.id,
                    metadata.prompt_tokens?,
                    metadata.completion_tokens?,
                    metadata.cache_read_tokens.unwrap_or(0),
                    metadata.cache_creation_tokens.unwrap_or(0),
                )
            });
            report.call.outcome = LlmOutcome::Completed;
            if stream_output {
                ctx.stdout.write_all(b"\n").await?;
            }
            let duration = report.started.elapsed().as_millis();
            return Ok(Reply {
                text,
                metadata,
                duration_ms: duration.try_into().unwrap_or(u64::MAX),
            });
        }
        // The shell's own error: the reader left, or a budget is spent.
        Ok(Err(CallError::Failure(Failure::Shell(error)))) => return Err(error.into()),
        Ok(Err(CallError::Failure(failure))) => (failure, "the reply was too long".to_string()),
        Ok(Err(CallError::Provider(error))) => {
            (provider_failure(&error, &model.spec()), error.to_string())
        }
        Err(_) => {
            let text = format!(
                "No complete reply from {} within {} seconds",
                model.spec(),
                limits.timeout.as_secs_f64()
            );
            (fail(&text), text)
        }
    };
    report.call.outcome = LlmOutcome::Failed(detail);
    drop(report);
    if streamed {
        ctx.stdout.write_all(b"\n").await?;
    }
    Err(failure)
}

fn total(parts: [Option<u32>; 3]) -> Option<u64> {
    parts
        .into_iter()
        .flatten()
        .map(u64::from)
        .reduce(|a, b| a + b)
}

enum CallError {
    Provider(everruns_contracts::AgentLoopError),
    Failure(Failure),
}

impl From<everruns_contracts::AgentLoopError> for CallError {
    fn from(error: everruns_contracts::AgentLoopError) -> Self {
        Self::Provider(error)
    }
}

impl<E: Into<Failure>> From<E> for CallError {
    fn from(error: E) -> Self {
        Self::Failure(error.into())
    }
}

struct Output<'a> {
    ctx: &'a CommandContext<'a>,
    stream_output: bool,
    show_reasoning: bool,
    limit: usize,
}

/// Run the call and pass the reply on as it arrives.
async fn receive(
    request: &Request<'_>,
    messages: Vec<Message>,
    config: &LlmCallConfig,
    output: &Output<'_>,
    streamed: &mut bool,
) -> std::result::Result<(String, LlmCompletionMetadata), CallError> {
    let provider = request.model.provider;
    let mut events = provider.chat_completion_stream(messages, config).await?;
    let mut text = String::new();
    let mut size = 0;
    let mut in_reasoning = false;
    while let Some(event) = events.next().await {
        let (delta, reasoning) = match event? {
            LlmStreamEvent::TextDelta(delta) => (delta, false),
            LlmStreamEvent::ReasoningDelta { delta, .. } => (delta, true),
            // Another message of the same reply: OpenAI models may send a
            // commentary before the answer. A schema applies to each of them,
            // and the last one is the answer.
            LlmStreamEvent::MessagePhase(_) if !text.is_empty() => {
                if request.schema.is_some() {
                    text.clear();
                    continue;
                }
                ("\n\n".to_string(), false)
            }
            LlmStreamEvent::Done(metadata) => return Ok((text, *metadata)),
            LlmStreamEvent::Error(error) => return Err(error.into_agent_error().into()),
            _ => continue,
        };
        // THREAT[TM-LLM-003]: a reply is held in memory for the log.
        size += delta.len();
        if size > output.limit {
            return Err(CallError::Failure(fail(format!(
                "The reply is larger than the {} bytes allowed here",
                output.limit
            ))));
        }
        if reasoning {
            // Models that hide their reasoning send empty pieces of it.
            if output.show_reasoning && output.stream_output && !delta.is_empty() {
                note(output.ctx, &delta).await?;
                in_reasoning = true;
            }
            continue;
        }
        if output.stream_output {
            if std::mem::take(&mut in_reasoning) {
                note(output.ctx, "\n").await?;
            }
            output.ctx.stdout.write_all(delta.as_bytes()).await?;
            *streamed = true;
        }
        text.push_str(&delta);
    }
    Err(CallError::Failure(fail(
        "The connection ended before the reply was complete",
    )))
}

async fn messages(ctx: &CommandContext<'_>, request: &Request<'_>) -> Result<Vec<Message>> {
    let mut messages = Vec::new();
    let instruction = request.prompted_schema().map(schema::instruction);
    let system: Vec<_> = request.system.iter().chain(&instruction).cloned().collect();
    if !system.is_empty() {
        messages.push(Message::text(MessageRole::System, system.join("\n\n")));
    }
    let dir = files::user_dir(ctx);
    // THREAT[TM-LLM-003]: an edited log can name one large attachment many times.
    let mut budget = request.budget.clone();
    for entry in &request.history {
        let mut parts = Vec::new();
        for reference in &entry.attachments {
            let lost = || fail(format!("Attachment {} is no longer stored", reference.id));
            let path = files::stored_attachment(&dir, &reference.id).ok_or_else(lost)?;
            let size = ctx.fs.stat(&path).await.map_err(|_| lost())?.size;
            budget.take(usize::try_from(size).unwrap_or(usize::MAX))?;
            let content = ctx.fs.read_file(&path).await.map_err(|_| lost())?;
            let attachment = Attachment {
                mime: reference.mime.clone(),
                content,
                filename: None,
            };
            parts.push(attachment.part());
        }
        messages.push(user_message(&entry.prompt, parts));
        messages.push(Message::text(MessageRole::Assistant, &entry.response));
    }
    let parts = request.attachments.iter().map(Attachment::part).collect();
    messages.push(user_message(&request.prompt, parts));
    Ok(messages)
}

fn user_message(prompt: &str, mut parts: Vec<LlmContentPart>) -> Message {
    if parts.is_empty() {
        return Message::text(MessageRole::User, prompt);
    }
    if !prompt.is_empty() {
        parts.push(LlmContentPart::text(prompt));
    }
    Message::parts(MessageRole::User, parts)
}

/// Check what is known about the model before paying for a call.
fn call_config(config: &Config, request: &Request<'_>) -> Result<LlmCallConfig> {
    let model = &request.model;
    let profile = model.profile();
    let lacks = |what: &str| fail(format!("{} does not support {what}", model.spec()));
    if !request.attachments.is_empty() && profile.as_ref().is_some_and(|p| !p.attachment) {
        return Err(lacks("attachments"));
    }
    let mut call = LlmCallConfig::new(&model.id);
    for (key, value) in &request.options {
        let text = value.as_str().map_or_else(|| value.to_string(), Into::into);
        let invalid = || fail(format!("Invalid value for option {key}: {text}"));
        match key.as_str() {
            "temperature" => {
                if profile.as_ref().is_some_and(|p| !p.temperature) {
                    return Err(lacks("the temperature option"));
                }
                let number: f32 = text.parse().map_err(|_| invalid())?;
                if !(0.0..=2.0).contains(&number) {
                    return Err(invalid());
                }
                call.temperature = Some(number);
            }
            "max_tokens" | "max_output_tokens" => {
                let tokens = text.parse().ok().filter(|tokens| *tokens > 0);
                call.max_tokens = Some(tokens.ok_or_else(invalid)?);
            }
            "reasoning_effort" => {
                if profile.as_ref().is_some_and(|p| !p.reasoning) {
                    return Err(lacks("the reasoning_effort option"));
                }
                let effort = serde_json::from_value::<ReasoningEffort>(text.as_str().into());
                call.reasoning_effort = Some(effort.map_err(|_| invalid())?);
            }
            "verbosity" => {
                if !["low", "medium", "high"].contains(&text.as_str()) {
                    return Err(invalid());
                }
                call.verbosity = Some(text);
            }
            _ => {
                return Err(fail(format!(
                    "Unknown option {key}, use temperature, max_tokens, reasoning_effort \
                     or verbosity"
                )));
            }
        }
    }
    if let Some(ceiling) = config.limits.max_output_tokens {
        call.max_tokens = Some(
            call.max_tokens
                .map_or(ceiling, |tokens| tokens.min(ceiling)),
        );
    }
    if request.prompted_schema().is_none() {
        call.response_format = request.schema.clone().map(schema::response_format);
    }
    Ok(call)
}

fn entry(request: &Request<'_>, reply: &Reply) -> log::Entry {
    let metadata = &reply.metadata;
    let id = uuid::Uuid::now_v7().simple().to_string();
    let conversation_id = match request.history.last() {
        Some(entry) => entry.conversation_id.clone(),
        None => uuid::Uuid::now_v7().simple().to_string(),
    };
    log::Entry {
        id,
        conversation_id,
        datetime_utc: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        model: request.model.spec(),
        options: request.options.clone(),
        system: request.system.clone(),
        prompt: request.prompt.clone(),
        attachments: request.attachments.iter().map(|a| a.reference()).collect(),
        schema: request.schema.clone(),
        response: reply.text.clone(),
        input_tokens: total([
            metadata.prompt_tokens,
            metadata.cache_read_tokens,
            metadata.cache_creation_tokens,
        ]),
        output_tokens: metadata.completion_tokens.map(u64::from),
        duration_ms: reply.duration_ms,
    }
}

/// Log the call. The reply is already paid for, so a log that cannot be
/// written, as on a read-only filesystem, is a warning.
async fn store(ctx: &CommandContext<'_>, request: &Request<'_>, entry: &log::Entry) -> Result<()> {
    let dir = files::user_dir(ctx);
    let written = async {
        for attachment in &request.attachments {
            let id = attachment.reference().id;
            if let Some(path) = files::stored_attachment(&dir, &id) {
                files::make_parent(ctx, &path).await?;
                ctx.fs.write_file(&path, &attachment.content).await?;
            }
        }
        log::append(ctx, entry).await
    };
    match written.await {
        Ok(()) => Ok(()),
        Err(error) => {
            let reason = reason(&error);
            note(ctx, &format!("Warning: not logged: {reason}\n")).await
        }
    }
}

pub(crate) fn usage_text(input: Option<u64>, output: Option<u64>) -> String {
    let part = |tokens: Option<u64>, name: &str| tokens.map(|n| format!("{n} {name}"));
    let parts = [part(input, "input"), part(output, "output")];
    match parts.into_iter().flatten().collect::<Vec<_>>() {
        parts if parts.is_empty() => "not reported".into(),
        parts => parts.join(", "),
    }
}
