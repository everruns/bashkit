//! Packages a bashkit [`Command`](bashkit::Command) for the Python and Node
//! bindings.
//!
//! The package is a library of its own, with its own copy of bashkit. What it
//! hands to the shell is a C interface (`bashkit::interop::command`), so the two
//! may be of different releases and built by different compilers.

pub use bashkit::interop::command::{
    BashkitCommandAbiOwnedHandleV1 as CommandHandle, CommandInfo, export_command,
};

#[cfg(feature = "node")]
pub mod node;
#[cfg(feature = "python")]
pub mod python;
