//! The native half of `@everruns/bashkit-llm`.

use bashkit_add_on::node::{CommandExternal, external};
use bashkit_llm::options::{LlmOptions, MeteredLlm};
use napi_derive::napi;

#[napi]
pub struct NativeLlm(MeteredLlm);

#[napi]
impl NativeLlm {
    /// `options` is `LlmOptions` as JSON.
    #[napi(constructor)]
    pub fn new(options: String) -> napi::Result<Self> {
        let options: LlmOptions = serde_json::from_str(&options).map_err(|e| {
            // Without the position in the JSON, which the caller has not seen.
            let message = e.to_string();
            let message = message.split(" at line ").next().unwrap_or_default();
            napi::Error::from_reason(format!("llm: {message}"))
        })?;
        options
            .build()
            .map(Self)
            .map_err(|e| napi::Error::from_reason(e.to_string()))
    }

    #[napi(ts_return_type = "unknown")]
    pub fn create_command(&self) -> CommandExternal {
        external("llm", env!("CARGO_PKG_VERSION"), self.0.llm.clone())
    }

    #[napi(getter)]
    pub fn calls_used(&self) -> f64 {
        self.0.llm.calls_used() as f64
    }

    #[napi(getter)]
    pub fn tokens_used(&self) -> f64 {
        self.0.llm.tokens_used() as f64
    }

    #[napi(getter)]
    pub fn cost_usd(&self) -> f64 {
        self.0.cost_usd()
    }
}
