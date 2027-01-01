//! Bashkit as `/bin/sh` of a container.
//!
//! The `bashkit` CLI hides its host: files in memory, no environment, a command
//! budget. This program is the opposite on purpose, because the container is the
//! sandbox: `/` is the container's root, and working directory, environment and
//! exit code pass through. A separate binary, so that no flag, variable or
//! program name can turn the CLI into it.
//!
//! Options are not parsed here: the words go to the interpreter's own `sh`, which
//! knows `-ec`, `-o pipefail`, `-s` and script files the way bash does.

#[cfg(unix)]
mod root;
#[cfg(unix)]
mod shell;

/// musl's own allocator asks the kernel for a page and gives it back about once
/// per command, which is over a third of the time of a loop on Linux.
#[cfg(unix)]
#[global_allocator]
static ALLOCATOR: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[cfg(unix)]
fn main() {
    shell::main();
}

#[cfg(not(unix))]
fn main() {
    eprintln!("sh: made for Linux containers");
    std::process::exit(126);
}
