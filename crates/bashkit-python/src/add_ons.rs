//! Commands of separately installed packages, such as `bashkit-markkit`.
//!
//! An add-on's object has `__bashkit_command__()`, which returns a capsule with
//! a native command (`bashkit::interop::command`). The add-on is a library of
//! its own, so `pip install "bashkit[markkit]"` downloads nothing for the others.
//! Installing one turns nothing on: the host passes it in `commands=`.

use super::*;

const PROTOCOL: &str = "__bashkit_command__";

/// Whether `object` is an add-on's command and not a callback.
pub(crate) fn is_add_on(object: &Bound<'_, PyAny>) -> bool {
    !object.is_instance_of::<pyo3::types::PyType>() && object.hasattr(PROTOCOL).unwrap_or(false)
}

/// Add the commands of the `commands=` argument to `entries`.
pub(crate) fn parse(
    commands: Option<&Bound<'_, PyAny>>,
    entries: &mut Vec<PyCustomBuiltinEntry>,
) -> PyResult<()> {
    let Some(commands) = commands else {
        return Ok(());
    };
    if commands.is_instance_of::<PyDict>() || is_add_on(commands) {
        return Err(PyTypeError::new_err(
            "commands must be a list of add-on commands, such as [markkit()]",
        ));
    }
    for command in commands.try_iter()? {
        let command = command?;
        let entry = entry(None, &command)?;
        entries.retain(|e| e.name != entry.name);
        entries.push(entry);
    }
    Ok(())
}

#[cfg(target_family = "wasm")]
fn entry(_name: Option<String>, _command: &Bound<'_, PyAny>) -> PyResult<PyCustomBuiltinEntry> {
    Err(PyRuntimeError::new_err(
        "add-on commands are native and do not run in WebAssembly",
    ))
}

/// `name` replaces the add-on's own name for the command.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn entry(
    name: Option<String>,
    command: &Bound<'_, PyAny>,
) -> PyResult<PyCustomBuiltinEntry> {
    use bashkit::interop::command::{BashkitCommandAbiOwnedHandleV1, import_command};

    const CAPSULE_NAME: &std::ffi::CStr = c"bashkit.Command.v1";

    if !is_add_on(command) {
        let hint = if command.is_callable() {
            "; call it if it makes one, as in markkit(), or pass a callback in custom_builtins"
        } else {
            ""
        };
        return Err(PyTypeError::new_err(format!(
            "commands: {} is not an add-on command{hint}",
            command.repr()?
        )));
    }
    let capsule = command.call_method0(PROTOCOL)?;
    let capsule = capsule
        .cast::<PyCapsule>()
        .map_err(|_| PyTypeError::new_err(format!("{PROTOCOL}() must return a PyCapsule")))?;
    let raw = capsule
        .pointer_checked(Some(CAPSULE_NAME))?
        .as_ptr()
        .cast::<BashkitCommandAbiOwnedHandleV1>();
    if !raw.is_aligned() {
        return Err(PyRuntimeError::new_err("command capsule is not aligned"));
    }
    // SAFETY: a capsule of this name holds a handle from `export_command`, and
    // `capsule` keeps it alive for this call. The import takes its own reference.
    let native = unsafe { import_command(&(*raw).handle) }
        .map_err(|e| PyRuntimeError::new_err(format!("cannot use {}: {e}", command)))?;
    Ok(PyCustomBuiltinEntry {
        name: name.unwrap_or_else(|| native.info().name.clone()),
        callback: command.clone().unbind(),
        is_async: false,
        native: Some(native),
    })
}
