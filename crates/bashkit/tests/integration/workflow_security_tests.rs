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
/// code. That runs locally via `just sync-coreutils` in a credential-free
/// sandbox; no workflow may check out uutils, because a workflow job can sit
/// next to repository secrets or a write-scoped token.
#[test]
fn no_workflow_checks_out_uutils() {
    let dir = repo_root().join(".github/workflows");
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).expect("read workflows dir") {
        let path = entry.expect("dir entry").path();
        let text = fs::read_to_string(&path).expect("read workflow");
        if text.contains("repository: uutils/coreutils") {
            offenders.push(path.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "workflows must not check out uutils/coreutils (run `just sync-coreutils` locally): {offenders:?}"
    );
}
