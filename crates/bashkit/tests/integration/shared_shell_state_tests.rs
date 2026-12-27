//! State a job, pipeline stage or child shell shares with its parent: open
//! input fds (#3217), ended process ids (#3216), a script on stdin (#3213).
//!
//! The matrices `numbered-input`, `job-stdin`, `job-ids`, `errexit`,
//! `exit-trap-redirect`, `script-on-stdin` and `shell-start` compare the
//! small cases with bash. Here: limits, larger sizes and deeper nesting.

use bashkit::{Bash, ExecutionLimits};
use std::path::Path;

async fn run(script: &str) -> (String, i32) {
    let result = Bash::new().exec(script).await.unwrap();
    (result.stdout.text_lossy().into_owned(), result.exit_code)
}

#[tokio::test]
async fn an_input_fd_keeps_its_position_at_every_depth() {
    // One line per level; the last level hands the rest back.
    let mut body = "read -r x <&3; echo \"$x\"".to_string();
    for wrap in ["( B )", "{ B; } | cat", "{ B; } & wait", "eval 'B'"] {
        body = format!(
            "read -r x <&3; echo \"$x\"; {}",
            wrap.replace('B', &body.replace('\'', "'\\''"))
        );
    }
    let (out, _) = run(&format!(
        "seq 1 9 > l; exec 3< l; {body}; echo \"rest $(cat <&3 | tr '\\n' ' ')\""
    ))
    .await;
    assert_eq!(out, "1\n2\n3\n4\n5\nrest 6 7 8 9 \n");
}

#[tokio::test]
async fn sharing_an_input_fd_does_not_copy_it() {
    let limits = ExecutionLimits::new().max_live_intermediate_bytes(3 << 20);
    let mut bash = Bash::builder().limits(limits).build();
    let line = format!("{}\n", "x".repeat(1023));
    bash.fs()
        .write_file(Path::new("/big"), line.repeat(1024).as_bytes())
        .await
        .unwrap();
    // 1 MiB held by 40 jobs, stages and copies would be 40 MiB.
    let result = bash
        .exec(
            "exec 3< /big; for i in {1..20}; do
               { read -r x <&3; echo ${#x}; } &
               { read -r x <&3; echo ${#x}; } | cat
               exec 4<&3
             done; wait; wc -l <&3",
        )
        .await
        .unwrap();
    let out = result.stdout.text_lossy().into_owned();
    assert_eq!(out.matches("1023\n").count(), 40);
    assert!(out.ends_with("984\n"));
}

#[tokio::test]
async fn statuses_of_ended_processes_are_kept_up_to_a_cap() {
    let (out, _) = run("cat <(exit 3); first=$!
         for i in {1..1000}; do : <(exit 5); done
         wait $first; echo $?
         for i in {1..200}; do : <(exit 6); done
         wait $first 2>/dev/null; echo $?; wait $!; echo $?")
    .await;
    assert_eq!(out, "3\n127\n6\n");
}

/// A script on stdin with `n` data lines among its commands.
fn script_with_data(n: usize) -> String {
    format!(
        "bash <<'EOF'\ncount=0\n{}echo $count\nEOF",
        "read -r x\ntouch /ran\n[ \"$x\" = 'touch /ran' ] && ((count += 1))\n".repeat(n)
    )
}

#[tokio::test]
async fn data_in_a_script_on_stdin_never_runs() {
    for n in [1, 500, 2000] {
        let (out, _) = run(&format!(
            "{}; [ -e /ran ] && echo ran",
            script_with_data(n).replace("\nEOF", "\n:\nEOF\n:")
        ))
        .await;
        assert_eq!(out, format!("{n}\n"));
    }
}

#[tokio::test]
async fn data_that_does_not_parse_or_decode_never_runs() {
    let mut bash = Bash::new();
    let script = b"read -r a\nif ( ' \xff touch /ran\nread -r b\n$(touch /ran)\necho end\nread -r c\n\xffx; touch /ran\necho \"$LINENO\"\n";
    bash.fs().write_file(Path::new("/s"), script).await.unwrap();
    let result = bash
        .exec("cat /s | bash; [ -e /ran ] && echo ran; :")
        .await
        .unwrap();
    assert_eq!(result.stdout.text_lossy(), "end\n5\n");
    assert_eq!(result.stderr.text_lossy(), "");
}

#[tokio::test]
async fn a_script_that_moves_to_another_input_keeps_the_input_limit() {
    let limits = ExecutionLimits::new().max_input_bytes(4096);
    let mut bash = Bash::builder().limits(limits).build();
    let small = "echo small\n";
    let large = format!("{small}{}", ": x\n".repeat(2000));
    for (path, text) in [("/small", small), ("/large", &large)] {
        bash.fs()
            .write_file(Path::new(path), text.as_bytes())
            .await
            .unwrap();
    }
    let ok = bash.exec("echo 'exec < /small' | bash").await.unwrap();
    assert_eq!(ok.stdout.text_lossy(), "small\n");
    let refused = bash.exec("echo 'exec < /large' | bash").await;
    assert!(refused.is_err(), "ran past max_input_bytes");
}

#[tokio::test]
async fn a_script_by_path_is_a_shell_of_its_own() {
    let mut bash = Bash::new();
    let result = bash
        .exec(
            "mkdir /w; cd /w
             printf 'set -e\\nfalse\\necho no\\n' > s; chmod +x s
             printf 'if ./s; then echo y; else echo n; fi\\n' > t; chmod +x t
             if ./s; then echo y; else echo n; fi
             if ./t; then echo end; fi
             f() { ./s || echo or; }; f | cat; ! ./s && echo not",
        )
        .await
        .unwrap();
    assert_eq!(result.stdout.text_lossy(), "n\nn\nend\nor\nnot\n");
}

#[tokio::test]
async fn every_child_shell_has_the_bash_version_array() {
    let check = "echo ${#BASH_VERSINFO[@]} $(( BASH_VERSINFO[0] >= 4 ))";
    let (out, _) = run(&format!(
        "echo '{check}' > s; chmod +x s
         ./s; bash s; bash < s; bash -c '{check}'; bash -c \"bash -c '{check}'\""
    ))
    .await;
    assert_eq!(out, "6 1\n".repeat(5));
}

#[tokio::test]
async fn a_child_shell_starts_with_status_zero() {
    let (out, _) = run("echo 'echo $?' > s; chmod +x s
         false; ./s; false; bash s; false; bash < s; false; bash -c 'echo $?'
         false; bash -c ''; echo $?; false; . ./s; false; (echo $?)")
    .await;
    assert_eq!(out, "0\n0\n0\n0\n0\n1\n1\n");
}
