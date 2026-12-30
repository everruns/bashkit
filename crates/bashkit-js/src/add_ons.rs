//! Commands of separately installed packages, such as `@everruns/bashkit-markkit`.
//!
//! An add-on's object holds a native command as a tagged External
//! (`bashkit::interop::command`). The add-on is a library of its own, so an
//! install downloads nothing for the others. A shell has its command only if
//! the host passes it.

use super::*;
use bashkit::interop::command::{
    BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG, BashkitCommandAbiOwnedHandleV1, ImportedCommand,
    import_command,
};

fn import(external: Unknown<'_>) -> napi::Result<ImportedCommand> {
    let other = || napi::Error::from_reason("not a command of a bashkit add-on package");
    if external.get_type()? != ValueType::External {
        return Err(other());
    }
    let value = external.value();
    // THREAT[TM-INT-015]: only a value with the tag holds a command handle.
    let tag = sys::napi_type_tag {
        lower: BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG.0,
        upper: BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG.1,
    };
    let mut matched = false;
    // SAFETY: `value` is a live External of this environment.
    napi_status_result(
        unsafe { sys::napi_check_object_type_tag(value.env, value.value, &tag, &mut matched) },
        "verify command type tag",
    )?;
    if !matched {
        return Err(other());
    }
    let mut data = ptr::null_mut();
    // SAFETY: as above.
    napi_status_result(
        unsafe { sys::napi_get_value_external(value.env, value.value, &mut data) },
        "read command external",
    )?;
    let handle = ptr::NonNull::new(data.cast::<BashkitCommandAbiOwnedHandleV1>())
        .filter(|handle| handle.is_aligned())
        .ok_or_else(other)?;
    // SAFETY: the tag says that `data` is a handle, which lives as long as the
    // External. The import takes its own reference.
    unsafe { import_command(&handle.as_ref().handle) }
        .map_err(|e| napi::Error::from_reason(e.to_string()))
}

/// `name` replaces the add-on's own name for the command.
pub(super) fn register(
    state: &SharedState,
    name: Option<String>,
    external: Unknown<'_>,
) -> napi::Result<()> {
    let command = import(external)?;
    let name = name.unwrap_or_else(|| command.info().name.clone());
    state.host_registry.insert_command(name, command);
    Ok(())
}
