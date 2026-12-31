//! The native half of `@everruns/bashkit-llm`.

use bashkit_add_on::node::{CommandExternal, external};
use bashkit_llm::options::{LlmOptions, MeteredLlm};
use napi::bindgen_prelude::External;
use napi_derive::napi;

/// `options` is `LlmOptions` as JSON.
#[napi(ts_return_type = "unknown")]
pub fn create_llm(options: String) -> napi::Result<External<MeteredLlm>> {
    let options: LlmOptions = serde_json::from_str(&options).map_err(|e| {
        // Without the position in the JSON, which the caller has not seen.
        let message = e.to_string();
        let message = message.split(" at line ").next().unwrap_or_default();
        napi::Error::from_reason(format!("llm: {message}"))
    })?;
    options
        .build()
        .map(External::new)
        .map_err(|e| napi::Error::from_reason(e.to_string()))
}

#[napi(ts_return_type = "unknown")]
pub fn create_command(
    #[napi(ts_arg_type = "unknown")] metered: &External<MeteredLlm>,
) -> CommandExternal {
    external("llm", env!("CARGO_PKG_VERSION"), metered.llm.clone())
}

#[napi(object)]
pub struct Usage {
    pub calls: f64,
    pub tokens: f64,
    pub cost_usd: f64,
}

#[napi]
pub fn usage(#[napi(ts_arg_type = "unknown")] metered: &External<MeteredLlm>) -> Usage {
    Usage {
        calls: metered.llm.calls_used() as f64,
        tokens: metered.llm.tokens_used() as f64,
        cost_usd: metered.cost_usd(),
    }
}
