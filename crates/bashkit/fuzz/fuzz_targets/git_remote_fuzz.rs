//! Fuzz target for git's HTTPS remote helper (`git-wasi`)
//!
//! Feeds arbitrary bytes as both sides of the helper: the server's replies
//! (advertisement, upload-pack and receive-pack results) and what git writes
//! (capabilities, `connect`, pkt-line requests, a pack), to find:
//! - Host panics on malformed or truncated pkt-lines
//! - Hangs: the helper must end once either side closes (TM-GIT-019)
//!
//! Run with: cargo +nightly fuzz run git_remote_fuzz --features git-wasi -- -max_total_time=300

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    bashkit::testing::check_git_remote_helper(data);
});
