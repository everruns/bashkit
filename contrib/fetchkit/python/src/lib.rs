//! `bashkit_fetchkit._native`.

use bashkit_add_on::python::AddOnCommand;
use pyo3::prelude::*;

#[pyfunction]
fn fetchkit() -> AddOnCommand {
    AddOnCommand::new(
        "fetchkit",
        env!("CARGO_PKG_VERSION"),
        bashkit_fetchkit::Fetchkit,
    )
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<AddOnCommand>()?;
    module.add_function(wrap_pyfunction!(fetchkit, module)?)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))
}
