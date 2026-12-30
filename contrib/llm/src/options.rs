//! [`Llm`] from plain data, for bindings and configuration files.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{Llm, LlmConfigError, LlmLimits, Provider, drivers};

/// Everything that a host can say without code. In JSON the names are in
/// camelCase, and an unknown one is an error.
///
/// The keys turn providers on. They are tried in the order of the fields when
/// several offer a model.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[non_exhaustive]
pub struct LlmOptions {
    /// Turns on the provider `anthropic`.
    pub anthropic_key: Option<String>,
    /// Turns on the provider `openai`.
    pub openai_key: Option<String>,
    /// Turns on the provider `gemini`.
    pub gemini_key: Option<String>,
    /// Turns on the provider `openrouter`.
    pub openrouter_key: Option<String>,
    /// Another base URL for a provider, by its name.
    pub base_urls: BTreeMap<String, String>,
    /// As [`LlmBuilder::default_model`](crate::LlmBuilder::default_model).
    pub default_model: Option<String>,
    /// As [`LlmBuilder::alias`](crate::LlmBuilder::alias).
    pub aliases: BTreeMap<String, String>,
    /// As [`LlmBuilder::allow_models`](crate::LlmBuilder::allow_models).
    pub allow_models: Option<Vec<String>>,
    /// As [`LlmLimits::max_calls`].
    pub max_calls: Option<u64>,
    /// As [`LlmLimits::max_total_tokens`].
    pub max_total_tokens: Option<u64>,
    /// As [`LlmLimits::max_output_tokens`].
    pub max_output_tokens: Option<u32>,
    /// As [`LlmLimits::max_input_bytes`].
    pub max_input_bytes: Option<usize>,
    /// As [`LlmLimits::max_response_bytes`].
    pub max_response_bytes: Option<usize>,
    /// As [`LlmLimits::timeout`], in seconds.
    pub timeout_seconds: Option<f64>,
}

/// An [`Llm`] and what it has used.
#[derive(Clone)]
pub struct MeteredLlm {
    /// The command.
    pub llm: Llm,
    cost_usd: Arc<Mutex<f64>>,
}

impl MeteredLlm {
    /// Sum of the costs that are known, in US dollars.
    pub fn cost_usd(&self) -> f64 {
        *self.cost_usd.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl LlmOptions {
    /// Check the options and make the command.
    ///
    /// # Errors
    ///
    /// As [`LlmBuilder::build`](crate::LlmBuilder::build), and for a base URL of
    /// a provider that has no key or a timeout that is not a duration.
    pub fn build(mut self) -> Result<MeteredLlm, LlmConfigError> {
        let mut builder = Llm::builder();
        type Make = fn(&str, String) -> Provider;
        let providers: [(&str, Option<String>, Make); 4] = [
            ("anthropic", self.anthropic_key, |id, key| {
                drivers::anthropic::provider(id, key)
            }),
            ("openai", self.openai_key, |id, key| {
                drivers::openai::provider(id, key)
            }),
            ("gemini", self.gemini_key, |id, key| {
                drivers::gemini::provider(id, key)
            }),
            ("openrouter", self.openrouter_key, |id, key| {
                drivers::openrouter::provider(id, key)
            }),
        ];
        for (id, key, make) in providers {
            let Some(key) = key else { continue };
            if key.trim().is_empty() {
                return Err(LlmConfigError(format!("the key for {id} is empty")));
            }
            let mut provider = make(id, key);
            if let Some(url) = self.base_urls.remove(id) {
                provider = provider.base_url(url);
            }
            builder = builder.provider(provider);
        }
        if let Some(id) = self.base_urls.keys().next() {
            return Err(LlmConfigError(format!(
                "a base URL is set for '{id}', which is not a provider with a key"
            )));
        }

        let mut limits = LlmLimits::default();
        limits.max_calls = self.max_calls.or(limits.max_calls);
        limits.max_total_tokens = self.max_total_tokens;
        limits.max_output_tokens = self.max_output_tokens;
        limits.max_input_bytes = self.max_input_bytes.unwrap_or(limits.max_input_bytes);
        limits.max_response_bytes = self.max_response_bytes.unwrap_or(limits.max_response_bytes);
        if let Some(seconds) = self.timeout_seconds {
            limits.timeout = Duration::try_from_secs_f64(seconds)
                .map_err(|_| LlmConfigError("the timeout is not a number of seconds".into()))?;
        }

        let cost_usd = Arc::new(Mutex::new(0.0));
        let total = cost_usd.clone();
        builder = builder.limits(limits).on_call(move |call| {
            if let Some(cost) = call.cost_usd {
                *total.lock().unwrap_or_else(|e| e.into_inner()) += cost;
            }
        });
        if let Some(model) = self.default_model {
            builder = builder.default_model(model);
        }
        for (alias, model) in self.aliases {
            builder = builder.alias(alias, model);
        }
        if let Some(models) = self.allow_models {
            builder = builder.allow_models(models);
        }
        Ok(MeteredLlm {
            llm: builder.build()?,
            cost_usd,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(json: &str) -> String {
        match serde_json::from_str::<LlmOptions>(json) {
            Err(error) => error.to_string(),
            Ok(options) => options.build().err().expect("refused").to_string(),
        }
    }

    #[test]
    fn checks_the_options() {
        assert!(refused("{}").contains("at least one provider"));
        assert!(refused(r#"{"openaiKey":" "}"#).contains("key for openai is empty"));
        assert!(refused(r#"{"openAiKey":"k"}"#).contains("unknown field"));
        assert!(
            refused(r#"{"openaiKey":"k","baseUrls":{"gemini":"http://x"}}"#).contains("gemini")
        );
        assert!(refused(r#"{"openaiKey":"k","timeoutSeconds":-1}"#).contains("timeout"));
        assert!(
            refused(r#"{"openaiKey":"k","defaultModel":"claude-haiku-4.5"}"#).contains("claude")
        );
        let all = r#"{"anthropicKey":"a","openaiKey":"b","geminiKey":"c","openrouterKey":"d",
            "maxCalls":2,"aliases":{"fast":"gpt-6-luna"},"allowModels":["fast"]}"#;
        let metered = serde_json::from_str::<LlmOptions>(all)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!((metered.llm.calls_used(), metered.cost_usd()), (0, 0.0));
    }
}
