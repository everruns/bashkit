//! The object that a Node add-on returns, for `new Bash({ commands: [...] })`.

use super::{CommandHandle, CommandInfo, export_command};
use bashkit::Command;
use bashkit::interop::command::BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG;
use napi::bindgen_prelude::{ToNapiValue, sys};
use std::ffi::c_void;

/// `external` of the object that an add-on returns.
pub struct CommandExternal(CommandHandle);

/// The parts of an add-on's object: `{ name, version, external }`.
pub fn external(name: &str, version: &str, command: impl Command + 'static) -> CommandExternal {
    CommandExternal(export_command(CommandInfo::new(name, version), command))
}

unsafe extern "C" fn release(_env: sys::napi_env, data: *mut c_void, _hint: *mut c_void) {
    // SAFETY: `data` is the box that `to_napi_value` leaked, finalized once.
    drop(unsafe { Box::from_raw(data.cast::<CommandHandle>()) });
}

impl ToNapiValue for CommandExternal {
    unsafe fn to_napi_value(env: sys::napi_env, this: Self) -> napi::Result<sys::napi_value> {
        let data = Box::into_raw(Box::new(this.0)).cast::<c_void>();
        let mut value = std::ptr::null_mut();
        // SAFETY: `env` is live; `release` frees `data` when the value dies.
        let status = unsafe {
            sys::napi_create_external(env, data, Some(release), std::ptr::null_mut(), &mut value)
        };
        if status != sys::Status::napi_ok {
            // SAFETY: Node did not take `data`.
            drop(unsafe { Box::from_raw(data.cast::<CommandHandle>()) });
            return Err(napi::Error::from_reason("cannot create the command object"));
        }
        // The tag tells the shell that this External holds a command.
        let tag = sys::napi_type_tag {
            lower: BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG.0,
            upper: BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG.1,
        };
        // SAFETY: `value` is the External from above.
        if unsafe { sys::napi_type_tag_object(env, value, &tag) } != sys::Status::napi_ok {
            return Err(napi::Error::from_reason("cannot tag the command object"));
        }
        Ok(value)
    }
}
