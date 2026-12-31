//! The program as a container runs it, on this machine's own root.
#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn sh(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sh"))
        .args(args)
        .current_dir(dir)
        .env("FROM_HOST", "yes")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn sees_directory_environment_and_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let out = sh(
        &dir,
        &[
            "-ec",
            "echo $FROM_HOST $1; pwd; echo x > f; exit 7",
            "zero",
            "a",
        ],
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(text(&out.stdout), format!("yes a\n{}\n", dir.display()));
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "x\n");
}

#[test]
fn does_not_wait_for_input_it_does_not_need() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sh"))
        .args(["-c", "echo a; read x; echo $x"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The pipe stays open to the end of the test.
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"b\n").unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut out).unwrap();
    assert_eq!(out, "a\nb\n");
    assert!(child.wait().unwrap().success());
}

/// The shell's own program is the stub of `sh`, and stays where it is.
#[test]
fn hides_its_program() {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().canonicalize().unwrap().join("sh");
    std::fs::copy(env!("CARGO_BIN_EXE_sh"), &copy).unwrap();
    let out = Command::new(&copy)
        .args([
            "-c",
            "ls; cat sh; echo > sh; rm sh; mv sh x; echo hi > y; mv y sh; ls",
        ])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(text(&out.stdout), "y\n", "{}", text(&out.stderr));
    assert_eq!(
        std::fs::metadata(&copy).unwrap().len(),
        std::fs::metadata(env!("CARGO_BIN_EXE_sh")).unwrap().len()
    );
}

#[test]
fn ends_on_sigterm() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sh"))
        .args(["-c", "echo up; sleep 60"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut up = [0; 3];
    std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut up).unwrap();
    let start = Instant::now();
    let pid = child.id().to_string();
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(143));
    assert!(start.elapsed() < Duration::from_secs(5));
}
