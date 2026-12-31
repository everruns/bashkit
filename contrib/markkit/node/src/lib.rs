//! The native half of `@everruns/bashkit-markkit`.

use bashkit_add_on::node::{CommandExternal, external};
use napi_derive::napi;

#[napi(ts_return_type = "unknown")]
pub fn create_command() -> CommandExternal {
    external(
        "markkit",
        env!("CARGO_PKG_VERSION"),
        bashkit_markkit::Markkit,
    )
}
