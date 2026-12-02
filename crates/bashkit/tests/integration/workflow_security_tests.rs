//! Security regression tests for repository workflows.
//!
//! These tests keep high-impact CI credential boundaries explicit.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate must live under repo/crates/bashkit")
        .to_path_buf()
}

fn workflow(name: &str) -> String {
    let path = repo_root().join(".github/workflows").join(name);
    fs::read_to_string(path).expect("read workflow")
}

#[test]
fn c_api_windows_build_initializes_msvc_tools() {
    let wf = workflow("c-api-binaries.yml");

    assert!(
        wf.contains("uses: ilammy/msvc-dev-cmd@0b201ec74fa43914dc39ae48a89fd1d8cb592756"),
        "Windows C API builds must initialize the MSVC environment before invoking lib.exe and cl.exe"
    );
}

#[test]
fn c_api_release_recovery_can_use_current_main_workflow() {
    let wf = workflow("c-api-binaries.yml");

    assert!(
        wf.contains(
            r#"if [ "$GITHUB_SHA" != "$TAG_SHA" ] && [ "$GITHUB_SHA" != "$MAIN_SHA" ]; then"#
        ),
        "C API recovery must allow the current main workflow to rebuild an existing release tag"
    );
}

/// TM-INF-025: syncing the uutils port builds and runs third-party uutils
/// code. A workflow that does it (checks out uutils or runs
/// `sync-coreutils.sh`) must hold nothing worth stealing: no secrets, no
/// OIDC token, no write scope. It reports drift by failing; a maintainer
/// commits the sync.
#[test]
fn uutils_workflows_hold_no_secrets() {
    let dir = repo_root().join(".github/workflows");
    let mut found = 0;
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).expect("read workflows dir") {
        let path = entry.expect("dir entry").path();
        let text = fs::read_to_string(&path).expect("read workflow");
        // Any way of fetching or running uutils: checkout action, git clone,
        // the sync script, the multicall build or the differential gate.
        let lower = text.to_lowercase();
        let runs_uutils = [
            "uutils/coreutils",
            "sync-coreutils",
            "--bin coreutils",
            "bashkit_run_coreutils_diff",
        ]
        .iter()
        .any(|marker| lower.contains(marker));
        if !runs_uutils {
            continue;
        }
        found += 1;
        for banned in [
            "secrets.",
            ": write",
            "id-token",
            "github.token",
            "GITHUB_TOKEN",
        ] {
            if text.contains(banned) {
                offenders.push(format!("{}: {banned}", path.display()));
            }
        }
        if !text.contains("persist-credentials: false") {
            offenders.push(format!("{}: checkout persists credentials", path.display()));
        }
    }
    assert!(found > 0, "the weekly coreutils drift check must exist");
    assert!(
        offenders.is_empty(),
        "workflows that run uutils code must hold no credentials: {offenders:?}"
    );
}
