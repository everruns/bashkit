//! Where output goes when a script changes or copies fd 1 and 2 (#3250).
//!
//! The matrices `exec-output`, `saved-output`, `late-jobs` and
//! `exec-substitution` compare the small cases with bash. Here: limits,
//! larger sizes, deeper nesting, and what an embedding host sees.

use bashkit::{Bash, ExecutionLimits};
use std::sync::{Arc, Mutex};

async fn run(script: &str) -> String {
    let limits = ExecutionLimits::new()
        .max_commands(200_000)
        .max_loop_iterations(100_000)
        .max_total_loop_iterations(100_000);
    let mut bash = Bash::builder().limits(limits).build();
    let result = bash.exec(script).await.unwrap();
    result.stdout.text_lossy().into_owned()
}

#[tokio::test]
async fn a_saved_descriptor_leads_out_of_every_depth() {
    // Each level sends its own stdout away; fd 3 still reaches the caller.
    let mut body = "echo d5 >&3; echo lost".to_string();
    for (level, wrap) in [
        "( B ) > f",
        "x=$(B)",
        "{ B; } | cat > f",
        "{ B; } > f & wait",
    ]
    .iter()
    .enumerate()
    {
        body = format!("echo d{} >&3; {}", 4 - level, wrap.replace('B', &body));
    }
    let out = run(&format!("exec 3>&1; {body}; echo end")).await;
    assert_eq!(out, "d1\nd2\nd3\nd4\nd5\nend\n");
}

#[tokio::test]
async fn saving_and_restoring_in_a_loop_holds_no_chain() {
    for count in [500, 2_000] {
        let out = run(&format!(
            "for ((i = 0; i < {count}; i++)); do
               exec 3>&1 > f; echo $i; exec >&3 3>&-
               {{ echo $i >&4; }} 4>&1 > f
             done | tail -n 1; cat f | wc -l"
        ))
        .await;
        assert_eq!(out, format!("{}\n0\n", count - 1));
    }
}

#[tokio::test]
async fn exec_output_keeps_every_line_at_four_times_the_size() {
    for count in [3_000, 12_000] {
        let out = run(&format!(
            "exec 3>&1 > log; for i in $(seq {count}); do echo $i; done
             seq {count}; exec >&3; wc -l < log
             exec 4> >(wc -l); seq {count} >&4; exec 4>&-; wait $!"
        ))
        .await;
        assert_eq!(out.replace(' ', ""), format!("{}\n{count}\n", 2 * count));
    }
}

#[tokio::test]
async fn output_waiting_in_a_scope_is_within_the_live_byte_budget() {
    // THREAT[TM-DOS-103]: nothing takes fd 3's text while `$( )` runs.
    let script =
        "exec 3>&1; x=$(for i in {1..64}; do head -c 100000 /dev/zero >&3; done); echo done";
    let limits = |bytes| {
        ExecutionLimits::new()
            .max_live_intermediate_bytes(bytes)
            .max_stdout_bytes(100 << 20)
    };
    let mut tight = Bash::builder().limits(limits(2 << 20)).build();
    let error = tight.exec(script).await.unwrap_err().to_string();
    assert!(error.contains("live intermediate bytes"), "{error}");
    let mut roomy = Bash::builder().limits(limits(64 << 20)).build();
    let result = roomy.exec(script).await.unwrap();
    assert_eq!(result.stdout.len(), 6_400_000 + 5);
}

#[tokio::test]
async fn exec_substitutions_count_as_background_jobs() {
    // THREAT[TM-DOS-122]: the next one is refused, aloud.
    let limits = ExecutionLimits::new().max_background_jobs(4);
    let mut bash = Bash::builder().limits(limits).build();
    let result = bash
        .exec("for fd in 11 12 13 14 15; do eval \"exec $fd> >(cat)\" && echo ok; done; echo end")
        .await
        .unwrap();
    assert_eq!(result.stdout.text_lossy().matches("ok\n").count(), 4);
    assert!(
        result.stderr.text_lossy().contains("max 4 background jobs"),
        "{}",
        result.stderr
    );
}

#[tokio::test]
async fn an_exec_substitution_ends_with_the_call() {
    let mut bash = Bash::new();
    let first = bash
        .exec("exec > >(sed 's/^/p:/'); echo one; echo two")
        .await
        .unwrap();
    assert_eq!(first.stdout, "p:one\np:two\n");
    let second = bash.exec("echo three").await.unwrap();
    assert_eq!(second.stdout, "three\n");
}

#[tokio::test]
async fn an_exec_file_redirect_outlives_the_call() {
    let mut bash = Bash::new();
    let first = bash.exec("exec 3>&1 > log; echo one").await.unwrap();
    assert_eq!(first.stdout, "");
    let second = bash
        .exec("echo two; echo three >&3; exec >&3; cat log")
        .await
        .unwrap();
    assert_eq!(second.stdout, "three\none\ntwo\n");
}

#[tokio::test]
async fn an_exec_substitution_needs_concurrent_jobs() {
    let mut bash = Bash::builder().concurrent_jobs(false).build();
    let result = bash.exec("exec 3> >(cat); echo \"rc $?\"").await.unwrap();
    assert_eq!(result.stdout, "rc 1\n");
    assert!(
        result.stderr.text_lossy().contains("needs concurrent jobs"),
        "{}",
        result.stderr
    );
}

#[tokio::test]
async fn a_streaming_host_sees_the_same_order() {
    let script = "exec 3>&1; { echo a; echo b >&3; } > f; cat f
         x=$(echo c >&3; echo d); echo $x; cat <(echo e >&3; echo f)
         { sleep 0.01; echo g; } & wait; exec > log; echo hidden; exec >&3; echo h";
    let chunks = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&chunks);
    let mut bash = Bash::new();
    let result = bash
        .exec_streaming(
            script,
            Box::new(move |out, _err| sink.lock().unwrap().push_str(&out.text_lossy())),
        )
        .await
        .unwrap();
    let expected = "b\na\nc\nd\ne\nf\ng\nh\n";
    assert_eq!(result.stdout, expected);
    assert_eq!(*chunks.lock().unwrap(), expected);
}

#[tokio::test]
async fn messages_of_the_shell_itself_follow_exec() {
    let mut bash = Bash::new();
    let result = bash
        .exec(
            "exec 3>&2 2> log; nocmd; [[ 1 -eq a+ ]]; echo $((1 / 0))
             set -x; :; set +x
             exec 2>&3; grep -c . log; nocmd2",
        )
        .await
        .unwrap();
    // nocmd, [[ ]], the division, `+ :` and `+ set +x`.
    assert_eq!(result.stdout, "5\n");
    let stderr = result.stderr.text_lossy().into_owned();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("nocmd2"), "{stderr}");
}

#[tokio::test]
async fn killing_an_exec_substitution_gives_its_status() {
    let out = run("exec 3> >(sleep 30); p=$!; jobs; kill $p; wait $p; echo $?").await;
    assert_eq!(out, "143\n");
}

#[tokio::test]
async fn text_that_went_through_a_saved_descriptor_is_not_routed_again() {
    // fd 3 is the caller's stderr, fd 2 its stdout: `a` must stay on stderr
    // whatever kind of command the substitution belongs to.
    for (script, out) in [
        ("cat <(echo a >&3; echo b)", "b\n"),
        ("cat < <(echo a >&3; echo b)", "b\n"),
        ("echo $(echo a >&3; echo b)", "b\n"),
        ("x=$(echo a >&3; echo b); echo $x", "b\n"),
        ("echo b > >(echo a >&3; cat)", "b\n"),
        ("[[ $(echo a >&3; echo b) == b ]] && echo b", "b\n"),
        ("(( $(echo a >&3; echo 1) )) && echo b", "b\n"),
        ("for x in $(echo a >&3; echo b); do echo $x; done", "b\n"),
        ("case $(echo a >&3; echo b) in b) echo b;; esac", "b\n"),
        ("f() { echo $1; }; f $(echo a >&3; echo b)", "b\n"),
        ("f() { echo a >&3; echo b; }; f", "b\n"),
        ("{ echo a >&3; echo b; } | cat", "b\n"),
        ("{ echo a >&3; echo b; } & wait", "b\n"),
        ("eval 'echo a >&3; echo b'", "b\n"),
        ("trap 'echo a >&3; echo b' EXIT; true", "b\n"),
    ] {
        for streaming in [false, true] {
            let mut bash = Bash::new();
            let script = format!("exec 3>&2 2>&1; {script}");
            let result = if streaming {
                bash.exec_streaming(&script, Box::new(|_, _| {})).await
            } else {
                bash.exec(&script).await
            }
            .unwrap();
            assert_eq!(result.stdout, out, "{script} {streaming}");
            assert_eq!(result.stderr, "a\n", "{script} {streaming}");
        }
    }
}

#[tokio::test]
async fn reports_of_the_shell_follow_fd_2_in_every_command() {
    for command in [
        "declare -a a=([-9]=x y)",
        "a=(1); echo \"${a[-9]}\"",
        "echo \"$(< missing)\"",
        "declare -A m; m=([a]=1 x)",
        "readonly r=1; r=2 true",
        "readonly r=1; f() { :; }; r=2 f",
        "a=(1); a[-9]=2",
        "a=(1); [[ ${a[-9]} ]]",
        "a=(1); (( a[-9] ))",
        "a=(1); case ${a[-9]} in x) ;; esac",
        "a=(1); for x in ${a[-9]}; do :; done",
    ] {
        let mut bash = Bash::new();
        let result = bash
            .exec(&format!(
                "exec 3>&2 2> log; {command}\nexec 2>&3; grep -c . log"
            ))
            .await
            .unwrap();
        assert_eq!(result.stderr, "", "{command}");
        assert!(result.stdout.text_lossy().ends_with("1\n"), "{command}");
    }
}
