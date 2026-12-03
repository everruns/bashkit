//! Unix-only: uses `std::os::unix` (file modes, symlinks). The integration
//! binary is built on Windows by the `Test (Windows adoption shape)` job, so
//! this module must gate itself out rather than break that compile.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

/// Minimal stand-in for upstream harness's openai provider: the request line
/// the example patches, plus the `--stream` flag harness autodetects.
const FAKE_UPSTREAM_PROVIDER: &str = "#!/usr/bin/env bash\n\
[[ \"${1:-}\" == \"--stream\" ]] && shift\n\
request=\"$(jq -n '{model: $model, max_tokens: $max_tokens, messages: $msgs}')\"\n";

fn write_fake_upstream_provider(harness_dir: &Path) {
    let dir = harness_dir.join("plugins/openai/providers");
    fs::create_dir_all(&dir).unwrap();
    write_executable(&dir.join("openai"), FAKE_UPSTREAM_PROVIDER);
}

fn example_script() -> String {
    format!(
        "{}/../../examples/harness-openai-joke.sh",
        env!("CARGO_MANIFEST_DIR")
    )
}

#[test]
fn harness_example_installs_non_streaming_openai_override() {
    let temp = tempfile::tempdir().unwrap();
    let harness_dir = temp.path().join("harness");
    let work_dir = temp.path().join("work");
    let fake_bashkit = temp.path().join("fake-bashkit");
    let stdout_file = temp.path().join("stdout.txt");

    fs::create_dir_all(harness_dir.join("bin")).unwrap();
    write_fake_upstream_provider(&harness_dir);
    fs::create_dir_all(&work_dir).unwrap();

    write_executable(
        &fake_bashkit,
        &format!(
            "#!/usr/bin/env bash\nset -euo pipefail\nprintf '%s\\n' \"${{FAKE_BASHKIT_STDOUT:-ok}}\"\nprintf '%s' \"${{FAKE_BASHKIT_STDOUT:-ok}}\" > \"{}\"\nexit \"${{FAKE_BASHKIT_EXIT:-0}}\"\n",
            stdout_file.display()
        ),
    );

    let output = Command::new("bash")
        .arg(example_script())
        .env("BASHKIT", &fake_bashkit)
        .env("HARNESS_DIR", &harness_dir)
        .env("WORK_DIR", &work_dir)
        .env("OPENAI_API_KEY", "dummy")
        .env("FAKE_BASHKIT_STDOUT", "ok")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let override_path = work_dir.join(".harness/providers/openai");
    assert!(override_path.exists());
    let override_body = fs::read_to_string(override_path).unwrap();
    assert!(override_body.contains("exec /work/.harness/provider-src/openai \"$@\""));
    assert!(
        !override_body.contains("--stream"),
        "override should suppress harness streaming autodetection"
    );

    let patched = fs::read_to_string(work_dir.join(".harness/provider-src/openai")).unwrap();
    assert!(
        patched.contains(
            "{model: $model, max_completion_tokens: $max_tokens, reasoning_effort: \"none\", messages: $msgs}"
        ),
        "GPT-6 needs max_completion_tokens and reasoning_effort none on Chat Completions:\n{patched}"
    );
    assert!(!patched.contains("max_tokens: $max_tokens,\n"));
}

#[test]
fn harness_example_fails_loudly_when_provider_patch_no_longer_applies() {
    let temp = tempfile::tempdir().unwrap();
    let harness_dir = temp.path().join("harness");
    let work_dir = temp.path().join("work");
    let fake_bashkit = temp.path().join("fake-bashkit");

    let providers = harness_dir.join("plugins/openai/providers");
    fs::create_dir_all(&providers).unwrap();
    fs::create_dir_all(&work_dir).unwrap();
    write_executable(
        &providers.join("openai"),
        "#!/usr/bin/env bash\nrequest=\"{model: $model, max_output: 1}\"\n",
    );
    write_executable(
        &fake_bashkit,
        "#!/usr/bin/env bash\nset -euo pipefail\nprintf '%s\\n' ok\n",
    );

    let output = Command::new("bash")
        .arg(example_script())
        .env("BASHKIT", &fake_bashkit)
        .env("HARNESS_DIR", &harness_dir)
        .env("WORK_DIR", &work_dir)
        .env("OPENAI_API_KEY", "dummy")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("max_tokens patch no longer applies"),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn harness_example_does_not_follow_preexisting_provider_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let harness_dir = temp.path().join("harness");
    let work_dir = temp.path().join("work");
    let providers_dir = work_dir.join(".harness/providers");
    let target_file = temp.path().join("target.txt");
    let fake_bashkit = temp.path().join("fake-bashkit");

    fs::create_dir_all(harness_dir.join("bin")).unwrap();
    write_fake_upstream_provider(&harness_dir);
    fs::create_dir_all(&providers_dir).unwrap();
    fs::write(&target_file, "victim data").unwrap();
    let mut perms = fs::metadata(&target_file).unwrap().permissions();
    perms.set_mode(0o600);
    fs::set_permissions(&target_file, perms).unwrap();
    symlink(&target_file, providers_dir.join("openai")).unwrap();

    write_executable(
        &fake_bashkit,
        "#!/usr/bin/env bash\nset -euo pipefail\nprintf '%s\n' ok\n",
    );

    let output = Command::new("bash")
        .arg(example_script())
        .env("BASHKIT", &fake_bashkit)
        .env("HARNESS_DIR", &harness_dir)
        .env("WORK_DIR", &work_dir)
        .env("OPENAI_API_KEY", "dummy")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(fs::read_to_string(&target_file).unwrap(), "victim data");
    assert_eq!(
        fs::metadata(&target_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let override_path = providers_dir.join("openai");
    assert!(
        !fs::symlink_metadata(&override_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(override_path)
            .unwrap()
            .contains("exec /work/.harness/provider-src/openai \"$@\"")
    );
}

#[test]
fn harness_example_fails_when_bashkit_prints_error_output() {
    let temp = tempfile::tempdir().unwrap();
    let harness_dir = temp.path().join("harness");
    let work_dir = temp.path().join("work");
    let fake_bashkit = temp.path().join("fake-bashkit");

    fs::create_dir_all(harness_dir.join("bin")).unwrap();
    write_fake_upstream_provider(&harness_dir);
    fs::create_dir_all(&work_dir).unwrap();

    write_executable(
        &fake_bashkit,
        "#!/usr/bin/env bash\nset -euo pipefail\nprintf '%s\\n' 'error: hook pipeline failed'\nexit 0\n",
    );

    let output = Command::new("bash")
        .arg(example_script())
        .env("BASHKIT", &fake_bashkit)
        .env("HARNESS_DIR", &harness_dir)
        .env("WORK_DIR", &work_dir)
        .env("OPENAI_API_KEY", "dummy")
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "script should fail on error-prefixed stdout"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("error: hook pipeline failed"),
        "stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn harness_example_skips_when_openai_quota_is_exhausted() {
    let temp = tempfile::tempdir().unwrap();
    let harness_dir = temp.path().join("harness");
    let work_dir = temp.path().join("work");
    let fake_bashkit = temp.path().join("fake-bashkit");

    fs::create_dir_all(harness_dir.join("bin")).unwrap();
    write_fake_upstream_provider(&harness_dir);
    fs::create_dir_all(&work_dir).unwrap();

    write_executable(
        &fake_bashkit,
        "#!/usr/bin/env bash\nset -euo pipefail\ncat <<'EOF'\nsession: /work/.harness/sessions/20260423-030213-1/~}\nerror: openai API error: You exceeded your current quota, please check your plan and billing details.\nprovider: openai\nmodel: gpt-4o\nEOF\nexit 0\n",
    );

    let output = Command::new("bash")
        .arg(example_script())
        .env("BASHKIT", &fake_bashkit)
        .env("HARNESS_DIR", &harness_dir)
        .env("WORK_DIR", &work_dir)
        .env("OPENAI_API_KEY", "dummy")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Skipping example"),
        "stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}
