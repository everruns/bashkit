// GENERATED MODULE INDEX. Edit individual `*_args.rs` files only via the
// `bashkit-coreutils-port` codegen tool — see crates/bashkit-coreutils-port.
#![allow(dead_code)]
//
// Each `<util>_args.rs` exposes `pub fn <util>_command() -> clap::Command`
// derived from uutils/coreutils' `uu_app()` definitions, with `translate!()`
// keys resolved against the corresponding `en-US.ftl`.

/// Pinned uutils/coreutils revision used by:
///
/// 1. The `bashkit-coreutils-port` codegen tool (`just sync-coreutils`
///    checks out uutils at this rev before regenerating `<util>_args.rs`).
/// 2. The `coreutils_differential_tests` body-drift harness (`just
///    sync-coreutils` builds the `coreutils` multicall from this same rev
///    before running the harness with `BASHKIT_RUN_COREUTILS_DIFF=1`).
///
/// Single source of truth: when this constant moves, both the args
/// surfaces and the body-drift gate move with it. Bumping is normally
/// the work of `just sync-coreutils`; manual
/// bumps require regenerating every `<util>_args.rs` file at the new
/// rev so headers stay aligned with this constant. The static test
/// `builtins::tests::generated_args_headers_match_pinned_uutils_\
/// revision` enforces that invariant.
//
// The constant is read at port time (codegen, justfile recipes)
// and at test time (the invariant assertion). Nothing in the lib's
// runtime path needs it, hence `allow(dead_code)`.
#[allow(dead_code)]
pub const UUTILS_REVISION: &str = "91776f6fb";

pub mod cat_args;
#[allow(clippy::collapsible_if, clippy::unwrap_used)]
pub mod extendedbigdecimal;
// `unused_imports`: the vendored module re-exports upstream's whole public
// surface (e.g. `ArgumentLocation`), of which bashkit's printf wrapper uses
// only part. Dropping a `pub use` would be an edit to generated code that
// the next sync undoes.
#[allow(clippy::collapsible_if, clippy::unwrap_used, unused_imports)]
pub mod format;
pub mod format_support;
pub mod ls_args;
pub mod mktemp_args;
#[allow(clippy::collapsible_if, clippy::unwrap_used)]
pub mod num_parser;
pub mod od_args;
pub mod readlink_args;
pub mod realpath_args;
pub mod shuf_args;
pub mod stat_args;
pub mod tac_args;
pub mod tee_args;
pub mod truncate_args;
