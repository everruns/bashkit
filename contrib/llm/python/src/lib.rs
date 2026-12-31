//! `bashkit_llm._native`.

use std::collections::BTreeMap;

use bashkit_add_on::python::AddOnCommand;
use bashkit_llm::options::{LlmOptions, MeteredLlm};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

/// The command with what it has used.
#[pyclass(extends = AddOnCommand, frozen)]
struct LlmCommand {
    metered: MeteredLlm,
}

#[pymethods]
impl LlmCommand {
    #[getter]
    fn calls_used(&self) -> u64 {
        self.metered.llm.calls_used()
    }

    #[getter]
    fn tokens_used(&self) -> u64 {
        self.metered.llm.tokens_used()
    }

    #[getter]
    fn cost_usd(&self) -> f64 {
        self.metered.cost_usd()
    }
}

#[pyfunction]
#[pyo3(signature = (
    *,
    anthropic_key=None,
    openai_key=None,
    gemini_key=None,
    openrouter_key=None,
    base_urls=None,
    default_model=None,
    aliases=None,
    allow_models=None,
    max_calls=None,
    max_total_tokens=None,
    max_output_tokens=None,
    max_input_bytes=None,
    max_response_bytes=None,
    timeout_seconds=None,
))]
#[allow(clippy::too_many_arguments)]
fn llm(
    py: Python<'_>,
    anthropic_key: Option<String>,
    openai_key: Option<String>,
    gemini_key: Option<String>,
    openrouter_key: Option<String>,
    base_urls: Option<BTreeMap<String, String>>,
    default_model: Option<String>,
    aliases: Option<BTreeMap<String, String>>,
    allow_models: Option<Vec<String>>,
    max_calls: Option<u64>,
    max_total_tokens: Option<u64>,
    max_output_tokens: Option<u32>,
    max_input_bytes: Option<usize>,
    max_response_bytes: Option<usize>,
    timeout_seconds: Option<f64>,
) -> PyResult<Py<LlmCommand>> {
    let mut options = LlmOptions::default();
    options.anthropic_key = anthropic_key;
    options.openai_key = openai_key;
    options.gemini_key = gemini_key;
    options.openrouter_key = openrouter_key;
    options.base_urls = base_urls.unwrap_or_default();
    options.default_model = default_model;
    options.aliases = aliases.unwrap_or_default();
    options.allow_models = allow_models;
    options.max_calls = max_calls;
    options.max_total_tokens = max_total_tokens;
    options.max_output_tokens = max_output_tokens;
    options.max_input_bytes = max_input_bytes;
    options.max_response_bytes = max_response_bytes;
    options.timeout_seconds = timeout_seconds;
    let metered = options
        .build()
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    let command = AddOnCommand::new("llm", env!("CARGO_PKG_VERSION"), metered.llm.clone());
    let object = PyClassInitializer::from(command).add_subclass(LlmCommand { metered });
    Py::new(py, object)
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<AddOnCommand>()?;
    module.add_class::<LlmCommand>()?;
    module.add_function(wrap_pyfunction!(llm, module)?)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))
}
