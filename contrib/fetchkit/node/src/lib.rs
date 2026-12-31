//! The native half of `@everruns/bashkit-fetchkit`.

use bashkit_add_on::node::{CommandExternal, external};
use napi_derive::napi;

#[napi(ts_return_type = "unknown")]
pub fn create_command() -> CommandExternal {
    external(
        "fetchkit",
        env!("CARGO_PKG_VERSION"),
        bashkit_fetchkit::Fetchkit,
    )
}
