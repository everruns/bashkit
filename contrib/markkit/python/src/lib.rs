//! `bashkit_markkit._native`.

use bashkit_add_on::python::AddOnCommand;
use pyo3::prelude::*;

#[pyfunction]
fn markkit() -> AddOnCommand {
    AddOnCommand::new(
        "markkit",
        env!("CARGO_PKG_VERSION"),
        bashkit_markkit::Markkit,
    )
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<AddOnCommand>()?;
    module.add_function(wrap_pyfunction!(markkit, module)?)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))
}
