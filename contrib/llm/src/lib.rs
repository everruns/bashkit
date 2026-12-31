#![doc = include_str!("../README.md")]
//!
//! # Decisions
//!
//! - **The host owns providers and keys.** The command only sees finished
//!   Everruns [`Provider`]s. `--key`, `llm keys` and key variables in the shell
//!   have no effect, so a script can neither read nor replace a credential.
//! - **The command never fetches a URL,** and never asks a provider to. A URL
//!   attachment would let a script without network access send data to any
//!   server through the provider (THREAT[TM-LLM-002]).
//! - **All files are in the virtual filesystem,** under the directory llm
//!   itself uses. Logs are JSON lines instead of SQLite, so `grep` and `jq`
//!   work on them.

/// Compiles the examples of the public guide.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/llm-command.md")]
struct Guide;

mod cli;
mod error;
mod files;
mod log;
mod models;
#[cfg(all(
    feature = "anthropic",
    feature = "openai",
    feature = "gemini",
    feature = "openrouter"
))]
pub mod options;
mod prompt;
mod schema;
mod template;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bashkit::{Command, CommandContext, CommandStatus};

pub use everruns_contracts::{self as contracts, Provider};
pub use everruns_drivers as drivers;

/// What one [`Llm`] may spend. The totals count over the lifetime of the
/// command and all its clones, not per script.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct LlmLimits {
    /// Model calls in total. Default 1000.
    pub max_calls: Option<u64>,
    /// Input and output tokens in total. Checked before each call, so the call
    /// that crosses the limit still completes. Default none.
    pub max_total_tokens: Option<u64>,
    /// Output tokens of one call. Also the ceiling for `-o max_tokens`.
    /// Default none: the model's own limit.
    pub max_output_tokens: Option<u32>,
    /// Bytes one call may send: prompt, fragments, attachments and history.
    /// Default 20 MiB.
    pub max_input_bytes: usize,
    /// Bytes one reply may have, reasoning included. Default 8 MiB.
    pub max_response_bytes: usize,
    /// Wall-clock time of one call. Default 10 minutes. The shell's own
    /// `ExecutionLimits::timeout` (30 seconds by default) also applies.
    pub timeout: Duration,
}

impl Default for LlmLimits {
    fn default() -> Self {
        Self {
            max_calls: Some(1000),
            max_total_tokens: None,
            max_output_tokens: None,
            max_input_bytes: 20 * 1024 * 1024,
            max_response_bytes: 8 * 1024 * 1024,
            timeout: Duration::from_secs(600),
        }
    }
}

impl LlmLimits {
    /// Set [`max_calls`](Self::max_calls).
    pub fn max_calls(mut self, calls: Option<u64>) -> Self {
        self.max_calls = calls;
        self
    }
    /// Set [`max_total_tokens`](Self::max_total_tokens).
    pub fn max_total_tokens(mut self, tokens: Option<u64>) -> Self {
        self.max_total_tokens = tokens;
        self
    }
    /// Set [`max_output_tokens`](Self::max_output_tokens).
    pub fn max_output_tokens(mut self, tokens: Option<u32>) -> Self {
        self.max_output_tokens = tokens;
        self
    }
    /// Set [`max_input_bytes`](Self::max_input_bytes).
    pub fn max_input_bytes(mut self, bytes: usize) -> Self {
        self.max_input_bytes = bytes;
        self
    }
    /// Set [`max_response_bytes`](Self::max_response_bytes).
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes;
        self
    }
    /// Set [`timeout`](Self::timeout).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// How a model call ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LlmOutcome {
    /// The model finished its reply.
    Completed,
    /// The call failed. This is the provider's full message, which the script
    /// does not see; it may name internal hosts.
    Failed(String),
    /// The script stopped reading, or its execution was cancelled. The provider
    /// may still bill the call; the token counts are not known.
    Cancelled,
}

/// One model call, for the host's metering and diagnostics.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct LlmCall {
    /// Provider id.
    pub provider: String,
    /// Model id as sent to the provider.
    pub model: String,
    /// Input tokens, cached ones included.
    pub input_tokens: Option<u64>,
    /// Output tokens.
    pub output_tokens: Option<u64>,
    /// Cost from the provider, or estimated from Everruns' price table.
    pub cost_usd: Option<f64>,
    /// Wall-clock time.
    pub duration: Duration,
    /// How it ended.
    pub outcome: LlmOutcome,
}

type Observer = Arc<dyn Fn(&LlmCall) + Send + Sync>;

/// The `llm` command. Register it with
/// [`BashBuilder::command`](bashkit::BashBuilder::command).
///
/// Clones share their limits. Make one `Llm` per tenant; the providers in it
/// can be shared.
#[derive(Clone)]
pub struct Llm {
    config: Arc<Config>,
}

pub(crate) struct Config {
    providers: Vec<Provider>,
    default_model: Option<String>,
    aliases: Vec<(String, String)>,
    allowed: Option<Vec<String>>,
    limits: LlmLimits,
    observer: Option<Observer>,
    calls: AtomicU64,
    tokens: AtomicU64,
}

impl Llm {
    /// Start with no providers.
    pub fn builder() -> LlmBuilder {
        LlmBuilder {
            providers: Vec::new(),
            default_model: None,
            aliases: Vec::new(),
            allowed: None,
            limits: LlmLimits::default(),
            observer: None,
        }
    }

    /// Model calls made so far.
    pub fn calls_used(&self) -> u64 {
        self.config.calls.load(Ordering::Relaxed)
    }

    /// Input and output tokens used so far.
    pub fn tokens_used(&self) -> u64 {
        self.config.tokens.load(Ordering::Relaxed)
    }
}

/// Builder for [`Llm`].
pub struct LlmBuilder {
    providers: Vec<Provider>,
    default_model: Option<String>,
    aliases: Vec<(String, String)>,
    allowed: Option<Vec<String>>,
    limits: LlmLimits,
    observer: Option<Observer>,
}

impl LlmBuilder {
    /// Add a provider, for example `drivers::anthropic::provider("anthropic", key)`.
    /// The order decides which one serves a model that several offer.
    pub fn provider(mut self, provider: Provider) -> Self {
        self.providers.push(provider);
        self
    }

    /// Model used without `-m`. By default, the first provider's chat model as
    /// recommended by Everruns.
    pub fn default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    /// Add a short name for a model.
    pub fn alias(mut self, alias: impl Into<String>, model: impl Into<String>) -> Self {
        self.aliases.push((alias.into(), model.into()));
        self
    }

    /// Allow only these models. Each entry names a model as `-m` does.
    pub fn allow_models<S: Into<String>>(mut self, models: impl IntoIterator<Item = S>) -> Self {
        self.allowed = Some(models.into_iter().map(Into::into).collect());
        self
    }

    /// Replace the default limits.
    pub fn limits(mut self, limits: LlmLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Call `observer` after each model call. It runs on the shell's task, so
    /// it must not block.
    pub fn on_call(mut self, observer: impl Fn(&LlmCall) + Send + Sync + 'static) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    /// Check the configuration and make the command.
    ///
    /// # Errors
    ///
    /// If there is no provider, if two share an id, or if the default model, an
    /// alias or an allowed model does not name a model of these providers.
    pub fn build(self) -> Result<Llm, LlmConfigError> {
        if self.providers.is_empty() {
            return Err(LlmConfigError("llm needs at least one provider".into()));
        }
        for (i, provider) in self.providers.iter().enumerate() {
            if self.providers[..i].iter().any(|p| p.id() == provider.id()) {
                return Err(LlmConfigError(format!(
                    "two llm providers are named '{}'",
                    provider.id()
                )));
            }
        }
        let mut config = Config {
            providers: self.providers,
            default_model: self.default_model,
            aliases: self.aliases,
            allowed: None,
            limits: self.limits,
            observer: self.observer,
            calls: AtomicU64::new(0),
            tokens: AtomicU64::new(0),
        };
        if let Some(names) = self.allowed {
            let mut allowed = Vec::new();
            for name in names {
                allowed.push(config.resolve(&name, &[]).map_err(LlmConfigError)?.spec());
            }
            config.allowed = Some(allowed);
        }
        let aliased = config.aliases.iter().map(|(_, model)| model.clone());
        for name in aliased.chain(config.default_model.clone()) {
            config.resolve(&name, &[]).map_err(LlmConfigError)?;
        }
        Ok(Llm {
            config: Arc::new(config),
        })
    }
}

/// An [`LlmBuilder`] that cannot work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmConfigError(String);

impl std::fmt::Display for LlmConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LlmConfigError {}

#[bashkit::async_trait]
impl Command for Llm {
    fn llm_hint(&self) -> Option<&'static str> {
        Some(
            "llm: Ask a language model (`llm 'PROMPT'`, `cat FILE | llm -s 'INSTRUCTION'`, \
             `-m MODEL`, `llm models`). Costs money; calls are limited.",
        )
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        match cli::run(&self.config, &ctx).await {
            Ok(()) => Ok(CommandStatus::success()),
            Err(error::Failure::Shell(error)) => Err(error),
            Err(error::Failure::Message { text, exit_code }) => {
                ctx.stderr.write_all(text.as_bytes()).await?;
                Ok(CommandStatus::with_code(exit_code))
            }
        }
    }
}
