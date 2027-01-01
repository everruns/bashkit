//! The rule for user names.

/// Checks a user name for [`BashBuilder::username`](crate::BashBuilder::username).
///
/// The name becomes the last part of `$HOME`, `/home/<name>`, so it must be one
/// path segment: not empty, `.` or `..`, and without `/`, `\\` and NUL.
///
/// A shell with a name that fails this check refuses every script. Call it
/// yourself to report the mistake earlier, as the language bindings do.
///
/// ```
/// assert!(bashkit::validate_username("agent").is_ok());
/// assert!(bashkit::validate_username("../../etc").is_err());
/// ```
// THREAT[TM-FS-020]: a host that makes the home folder below a root of its own
// would make `<root>/home/../../x`.
pub fn validate_username(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("username must not be empty");
    }
    if matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err("username must be one path segment");
    }
    Ok(())
}
