//! The object that a Python add-on returns, for `Bash(commands=[...])`.

use super::{CommandHandle, CommandInfo, export_command};
use bashkit::Command;
use pyo3::prelude::*;
use pyo3::types::PyCapsule;

const CAPSULE_NAME: &std::ffi::CStr = c"bashkit.Command.v1";

/// A command for `Bash(commands=[...])`.
///
/// Every shell that gets the same object shares the command, with its limits.
#[pyclass(name = "AddOnCommand", subclass, frozen)]
pub struct AddOnCommand {
    handle: CommandHandle,
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    version: String,
}

impl AddOnCommand {
    pub fn new(name: &str, version: &str, command: impl Command + 'static) -> Self {
        Self {
            handle: export_command(CommandInfo::new(name, version), command),
            name: name.into(),
            version: version.into(),
        }
    }
}

#[pymethods]
impl AddOnCommand {
    fn __bashkit_command__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        PyCapsule::new_with_value(py, self.handle.clone(), CAPSULE_NAME)
    }

    fn __repr__(&self) -> String {
        format!("<bashkit command {} {}>", self.name, self.version)
    }
}
