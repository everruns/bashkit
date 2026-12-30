//! Output that has to be there before its command ends: a script, `timeout`,
//! `env` or `jq` in front of a reader that acts on each line, and a command
//! that `timeout` stops.
//!
//! Expected outputs are what bash 5.2 and jq 1.7 print for the same scripts.
//! Time is paused, so the sleeps cost nothing and the clock is exact.

use bashkit::{Bash, ExecResult, ExecutionLimits};
use std::sync::{Arc, Mutex};
use std::time::Duration;

async fn run(script: &str) -> ExecResult {
    let limits = ExecutionLimits::new().timeout(Duration::from_secs(300));
    Bash::builder()
        .limits(limits)
        .build()
        .exec(script)
        .await
        .unwrap()
}

const TICKER: &str = "printf '%s\\n' '#!/bin/bash' 'for i in 1 2 3 4 5 6 7 8 9; do echo $i; sleep 10; done' > /tmp/tick
chmod +x /tmp/tick
";

/// A reader that saw nothing until the end could not stop the producer.
#[tokio::test(start_paused = true)]
async fn each_line_reaches_the_reader_when_it_is_printed() {
    for producer in [
        "/tmp/tick",
        "bash /tmp/tick",
        "timeout 100 /tmp/tick",
        "env A=1 /tmp/tick",
        "eval /tmp/tick",
        "timeout 100 bash -c 'env A=1 /tmp/tick'",
        "timeout 25 bash -c '/tmp/tick | cat'",
        #[cfg(feature = "jq")]
        "/tmp/tick | jq --unbuffered .",
        #[cfg(feature = "jq")]
        "/tmp/tick | cat | jq --unbuffered -c '. as $x | $x'",
        "/tmp/tick | sed -u 's/x/y/'",
        "/tmp/tick | sed --unbuffered -n '/x/!p'",
        "/tmp/tick | awk '{ print $1; fflush() }'",
        "/tmp/tick | awk '{ print $1; system(\"\") }'",
        "/tmp/tick | awk '{ system(\"echo \" $1) }'",
        "/tmp/tick | awk 'BEGIN { while ((getline l < \"-\") > 0) { print l; fflush() } }'",
        "/tmp/tick | awk '{ print | \"cat\" }'",
        "/tmp/tick | awk '{ printf \"%s\\n\", $1 | \"while read l; do echo $l; done\" }'",
        "awk 'BEGIN { while ((\"/tmp/tick\" | getline l) > 0) { print l; fflush() } }'",
        "/tmp/tick | stdbuf -oL cut -c 1",
        "/tmp/tick | tee /tmp/copy",
        "/tmp/tick | tee /dev/stderr 2>/dev/null",
        "/tmp/tick | xargs -n 1",
        "/tmp/tick | xargs -I{} echo {}",
        "/tmp/tick | xargs -L 1 echo",
        "timeout 100 bash -c '/tmp/tick | tee /tmp/copy | sed -u s/x/y/ | stdbuf -o0 cut -d, -f1'",
    ] {
        let script =
            format!("{TICKER}{producer} | while read -r n; do echo $n; [ $n = 2 ] && break; done");
        let started = tokio::time::Instant::now();
        let out = run(&script).await;
        assert_eq!(out.stdout, "1\n2\n", "{producer}: {}", out.stderr);
        // The next line finds the reader gone, one more for each stage between.
        let took = started.elapsed();
        assert!(took <= Duration::from_secs(61), "{producer}: {took:?}");
    }
}

/// When a reader gets the first of nine lines, printed ten seconds apart, was
/// measured with coreutils 9.4, GNU sed 4.9, grep 3.11, jq 1.7 and gawk 5.2:
/// `true` at once, `false` only when the tool ends.
const FIRST_LINE_AT_ONCE: &[(&str, bool)] = &[
    ("cat", true),
    ("cat -n", true),
    ("tee /tmp/copy", true),
    ("xargs -n 1", true),
    ("while read -r l; do echo $l; done", true),
    ("sed p", false),
    ("sed -n p", false),
    ("sed 'w /tmp/copy'", false),
    ("sed -u p", true),
    ("sed -un p", true),
    ("sed --unbuffered p", true),
    ("sed 1q", true),
    ("cut -c 1", false),
    ("tr a b", false),
    ("grep .", false),
    ("grep -o .", false),
    ("grep -n .", false),
    ("grep --line-buffered .", true),
    ("grep --line-buffered -A 1 -b .", true),
    ("grep -m 1 .", true),
    ("grep --line-buffered -c .", false),
    ("awk 1", false),
    ("awk '{ print; close(\"x\") }'", false),
    ("awk '{ print > \"/dev/stdout\" }'", false),
    ("awk '{ print; print 1 > \"/dev/stderr\" }'", false),
    ("awk '{ print; fflush() }'", true),
    ("awk '{ print; fflush(\"\") }'", true),
    ("awk '{ print; fflush(\"/dev/stdout\") }'", true),
    ("awk '{ print; system(\"\") }'", true),
    (
        "awk '{ print; \"date\" | getline d; close(\"date\") }'",
        true,
    ),
    ("awk '{ print } END { system(\"\") }'", false),
    ("awk '{ print | \"cat\" }'", true),
    ("awk '{ print | \"sed p\" }'", false),
    ("awk '{ print | \"sed -u p\" }'", true),
    ("awk '{ print | \"sort\" }'", false),
    ("stdbuf -oL cut -c 1", true),
    ("stdbuf -o0 cut -c 1", true),
    ("stdbuf --output=L sed p", true),
    ("stdbuf -oL tr a b", true),
    ("stdbuf -oL grep .", true),
    ("stdbuf -oL awk 1", true),
    ("stdbuf -oL awk '{ print } END { system(\"\") }'", true),
    ("stdbuf -oL bash -c 'sed p'", true),
    ("stdbuf -o4K sed p", false),
    ("stdbuf -o4 sed p", true),
    ("stdbuf -e0 sed p", false),
    ("head -n 9", false),
    ("tail -n +1", false),
    ("uniq", false),
    ("stdbuf -oL head -n 9", true),
    ("stdbuf -oL head -c 99", true),
    ("stdbuf -oL head -n -1", false),
    ("stdbuf -oL tail -n +1", true),
    ("stdbuf -oL tail -c +1", true),
    ("stdbuf -oL tail -n 9", false),
    ("stdbuf -oL uniq", true),
    ("stdbuf -oL uniq -u", true),
    ("stdbuf -oL nl", true),
    ("stdbuf -oL fold -s -w 5", true),
    ("stdbuf -oL expand", true),
    ("stdbuf -oL unexpand -a", true),
    ("stdbuf -oL rev", true),
    ("stdbuf -oL paste -d, - /dev/null", true),
    ("stdbuf -oL paste - -", true),
    ("stdbuf -oL paste -s", false),
    ("stdbuf -oL numfmt --to=si", true),
    ("stdbuf -oL strings -n 1", true),
    #[cfg(feature = "jq")]
    ("jq .", false),
    #[cfg(feature = "jq")]
    ("jq -R .", false),
    #[cfg(feature = "jq")]
    ("jq --unbuffered .", true),
    #[cfg(feature = "jq")]
    ("jq --unbuffered -R .", true),
    #[cfg(feature = "jq")]
    ("stdbuf -oL jq .", true),
];

#[tokio::test(start_paused = true)]
async fn lines_are_held_back_as_the_real_tools_do() {
    for (tool, at_once) in FIRST_LINE_AT_ONCE {
        let started = tokio::time::Instant::now();
        let out = run(&format!(
            "{TICKER}/tmp/tick | {tool} 2>/dev/null | {{ read -r l; echo got ${{#l}}; }}"
        ))
        .await;
        assert!(out.stdout.starts_with("got "), "{tool}: {}", out.stderr);
        assert_ne!(out.stdout, "got 0\n", "{tool}: {}", out.stderr);
        // The ticker finds out at its next write that nobody reads.
        let took = started.elapsed().as_secs();
        assert_eq!(took < 60, *at_once, "{tool}: {took} s");
    }
}

/// To a terminal the same tools print each line when it is ready; output that
/// goes elsewhere is held back there too.
#[tokio::test(start_paused = true)]
async fn a_terminal_shows_each_line_at_once() {
    async fn first_output(script: &str, terminal: bool) -> u64 {
        let started = tokio::time::Instant::now();
        let first = Arc::new(Mutex::new(None));
        let sink = Arc::clone(&first);
        let mut bash = Bash::builder()
            .limits(ExecutionLimits::new().timeout(Duration::from_secs(300)))
            .tty(1, terminal)
            .build();
        bash.execute(&format!("{TICKER}{script}"))
            .stdout_fn(move |bytes| {
                if !bytes.is_empty() {
                    let now = started.elapsed().as_secs();
                    sink.lock().unwrap().get_or_insert(now);
                }
                async { Ok(()) }
            })
            .await
            .unwrap();
        let first = *first.lock().unwrap();
        first.expect(script)
    }
    for tool in [
        "sed p",
        "cut -c 1",
        "tr a b",
        "grep .",
        "awk 1",
        "head -n 99",
        "tail -n +1",
        "uniq",
        "nl",
        "fold -w 5",
        "paste -",
        "comm - /tmp/tick",
        "join -a 1 - /tmp/tick",
        "pr -t",
        "pr",
        "pr -m -t - /tmp/tick",
        "od -w2",
        "tr -s a",
        "factor",
        "awk '{ print } END { system(\"\") }'",
        "awk 1 2>/dev/null",
        "awk '{ print | \"sed p\" }'",
        "bash -c 'sed p'",
        #[cfg(feature = "jq")]
        "jq .",
    ] {
        let script = format!("/tmp/tick | {tool}");
        assert_eq!(first_output(&script, true).await, 0, "{tool}");
        assert!(first_output(&script, false).await >= 80, "{tool}");
    }
    for elsewhere in [
        "/tmp/tick | sed p > /tmp/o; cat /tmp/o",
        "/tmp/tick | sed p | cat",
        "x=$(/tmp/tick | sed p); echo $x",
        "{ /tmp/tick | sed p; } > /tmp/o; cat /tmp/o",
        "/tmp/tick | stdbuf -o1K sed p",
    ] {
        assert!(first_output(elsewhere, true).await >= 80, "{elsewhere}");
    }
}

/// A full block goes out; the rest waits, and is lost with a tool that is
/// killed.
#[tokio::test(start_paused = true)]
async fn blocks_and_a_killed_tool() {
    // 1,000 lines of 5 bytes.
    let feed = "{ seq 1000 1999; sleep 60; }";
    for (tool, kept) in [
        ("sed ''", 4096),
        ("grep .", 4096),
        ("cut -c 1-", 4096),
        ("awk 1", 4096),
        ("awk '1; END { system(\"\") }'", 4096),
        #[cfg(feature = "jq")]
        ("jq .", 4096),
        ("stdbuf -o1000 sed ''", 5000),
        ("stdbuf -o3K sed ''", 3072),
        ("sed -u ''", 5000),
        ("cat", 5000),
        ("tee /tmp/copy", 5000),
    ] {
        for script in [
            format!(
                "timeout 5 bash -c '{feed} | {}' | wc -c",
                tool.replace('\'', "'\\''")
            ),
            format!(
                "timeout 5 bash -c '{feed} | {} > /tmp/o'; wc -c < /tmp/o",
                tool.replace('\'', "'\\''")
            ),
        ] {
            let out = run(&script).await;
            assert_eq!(
                out.stdout.trim(),
                kept.to_string(),
                "{script}: {}",
                out.stderr
            );
        }
    }
}

#[tokio::test]
async fn stdbuf_reads_its_options_as_gnu_does() {
    let hint = "Try 'stdbuf --help' for more information.\n";
    for (command, stdout, stderr, status) in [
        ("stdbuf -oL printenv _STDBUF_O", "L\n", "", 0),
        (
            "stdbuf -o0 -i 0 -e L printenv _STDBUF_I _STDBUF_E",
            "0\nL\n",
            "",
            0,
        ),
        ("stdbuf --output=1K printenv _STDBUF_O", "1024\n", "", 0),
        ("stdbuf -o1kB printenv _STDBUF_O", "1000\n", "", 0),
        ("stdbuf -oL sh -c 'exit 3'", "", "", 3),
        ("echo x | stdbuf -oL cat", "x\n", "", 0),
        (
            "stdbuf cat",
            "",
            &format!("stdbuf: you must specify a buffering mode option\n{hint}"),
            125,
        ),
        (
            "stdbuf -oL",
            "",
            &format!("stdbuf: missing operand\n{hint}"),
            125,
        ),
        (
            "stdbuf -iL cat",
            "",
            &format!("stdbuf: line buffering stdin is meaningless\n{hint}"),
            125,
        ),
        ("stdbuf -oX cat", "", "stdbuf: invalid mode 'X'\n", 125),
        ("stdbuf -o '' cat", "", "stdbuf: invalid mode ''\n", 125),
        (
            "stdbuf -oL A=1",
            "",
            "stdbuf: failed to run command 'A=1': No such file or directory\n",
            127,
        ),
    ] {
        let out = run(command).await;
        assert_eq!(
            (&*out.stdout, &*out.stderr, out.exit_code),
            (stdout, stderr, status),
            "{command}"
        );
    }
}

/// A redirect on a script, a group or a loop holds nothing back: its stdout is
/// still the pipe, or the caller.
#[tokio::test(start_paused = true)]
async fn a_redirected_producer_prints_at_once() {
    for producer in [
        "/tmp/tick 2>/dev/null",
        "/tmp/tick 2>/tmp/err",
        "/tmp/tick 2>&1",
        "{ /tmp/tick; } 2>/dev/null",
        "( /tmp/tick ) 2>&1",
        "{ { /tmp/tick; } 2>&1; } 2>/dev/null",
        "bash /tmp/tick 2>&1",
        "for i in 1 2 3 4 5 6 7 8 9; do echo $i; sleep 10; done 2>/dev/null",
        "timeout 95 /tmp/tick 2>/dev/null",
        "env A=1 /tmp/tick 2>&1",
        "f 2>/dev/null",
        "/tmp/tick | xargs -n 1 2>/dev/null",
        "/tmp/tick | while read -r l; do echo $l; done 2>/dev/null",
        "/tmp/tick | cat 2>/dev/null",
        "exec 2>/dev/null; /tmp/tick",
    ] {
        let started = tokio::time::Instant::now();
        let out = run(&format!(
            "{TICKER}f() {{ /tmp/tick; }}
             {{ {producer}; }} | while read -r n; do echo $n; [ $n = 2 ] && break; done"
        ))
        .await;
        assert_eq!(out.stdout, "1\n2\n", "{producer}: {}", out.stderr);
        let took = started.elapsed();
        assert!(took <= Duration::from_secs(41), "{producer}: {took:?}");
    }
}

/// What such a producer prints arrives once and in order, whoever takes it.
#[tokio::test]
async fn redirected_regions_pass_their_output_on_once() {
    for script in [
        "{ echo a; echo b >&2; echo c; } 2>/dev/null",
        "{ echo a; echo b >&2; echo c; } 2>&1",
        "echo 0; { echo a; echo b >&2; } 2>&1; echo c",
        "{ echo a; echo b >&2; echo c; } 2>/tmp/e; cat /tmp/e",
        "{ { echo a; echo b >&2; } 2>&1; echo c >&2; echo d; } 2>/tmp/e; cat /tmp/e",
        "{ echo a; echo b >&3; echo c; } 3>&1 2>/dev/null",
        "exec 3>&1; { echo b >&3; echo a; echo b >&3; } 2>/dev/null",
        "{ echo a; } 2>&1 >/tmp/o; echo b; cat /tmp/o",
        "{ echo a >&2; echo b; } 2>&1 >/dev/null",
        "exec 4>&1 >/tmp/o; { echo a; } 2>/dev/null; exec >&4; cat /tmp/o; echo z",
        "x=$({ echo a; echo b; } 2>/dev/null); echo \"$x\"",
        "{ echo a; { echo b; } > /tmp/o; echo c; } 2>/dev/null; cat /tmp/o",
        "f() { echo a; return 3; }; f 2>/dev/null; echo $?",
        "bash -c 'echo a; exit 4' 2>&1; echo $?",
        "{ seq 5000; } 2>/dev/null | md5sum",
        "{ printf 'h\\303'; printf '\\251\\n'; echo \u{20ac}; } 2>/dev/null",
        "{ echo a; trap 'echo t' EXIT; } 2>/dev/null; echo b",
        "for i in 1 2 3; do echo $i; echo e$i >&2; done 2>&1 | cat -n",
        "{ echo a; } 2>/dev/null; { echo b; } 2>/dev/null; echo c",
        "eval 'echo a; echo b' 2>/dev/null; echo c",
        "{ jobs; echo a & wait; } 2>/dev/null",
        "echo 'a b' | xargs -n 1 echo 2>/dev/null",
        "echo a | awk '{ print; system(\"echo s\"); print \"z\" }' 2>/dev/null",
    ] {
        let whole = run(script).await;
        assert!(!whole.stdout.is_empty(), "{script}: {}", whole.stderr);
        let (streamed, _) = run_live(script).await;
        assert_eq!(whole.stdout, streamed, "{script}");
        let piped = run(&format!("{{ {script}\n}} | cat")).await;
        assert_eq!(whole.stdout, piped.stdout, "{script}");
        let taken = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&taken);
        Bash::new()
            .execute(script)
            .stdout_fn(move |bytes| {
                sink.lock().unwrap().extend(bytes);
                async { Ok(()) }
            })
            .await
            .unwrap();
        let taken = taken.lock().unwrap().clone();
        assert_eq!(whole.stdout.as_bytes(), taken, "{script}");
    }
}

/// `head` has its line after 0 s and the ticker finds out at its next write.
#[tokio::test(start_paused = true)]
async fn a_reader_that_leaves_ends_the_producer() {
    for producer in ["/tmp/tick", "timeout 100 /tmp/tick", "env A=1 /tmp/tick"] {
        let started = tokio::time::Instant::now();
        let out = run(&format!(
            "{TICKER}{producer} | head -n 1; echo ${{PIPESTATUS[0]}}"
        ))
        .await;
        assert_eq!(out.stdout, "1\n141\n", "{producer}: {}", out.stderr);
        let took = started.elapsed();
        assert!(took <= Duration::from_secs(11), "{producer}: {took:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_returns_what_was_printed_before_it() {
    for (script, stdout) in [
        ("x=$(timeout 15 /tmp/tick); echo $? $x", "124 1 2\n"),
        ("timeout 15 /tmp/tick; echo $?", "1\n2\n124\n"),
        (
            "timeout 15 /tmp/tick > /tmp/o; echo $?; cat /tmp/o",
            "124\n1\n2\n",
        ),
        ("timeout 15 /tmp/tick | tail -n 1; echo ${PIPESTATUS[0]}", "2\n124\n"),
        (
            "timeout 15 bash -c 'echo a; timeout 5 /tmp/tick; echo b; sleep 20; echo c'; echo $?",
            "a\n1\nb\n124\n",
        ),
        // The shell goes on where it was.
        (
            "f() { local v=1; timeout 5 bash -c 'cd /tmp; sleep 9'; echo $v $PWD; }; cd /; f a; echo $#",
            "1 /\n0\n",
        ),
        // Nothing of the stopped commands adds up.
        (
            "for i in {1..300}; do timeout 0.01 bash -c 'f() { for x in 1; do . /tmp/tick; done; }; f'; done > /dev/null
             trap 'echo exit' EXIT; f() { bash -c 'bash -c \"echo in\"'; return 3; }; f; echo $?",
            "in\n3\nexit\n",
        ),
        // Stopped halfway through a word.
        (
            "export a='x  y'; g='*'; for w in '${u:-$(sleep 9)}' '\"${a/x/$(sleep 9)}\"' '${a#$(sleep 9)}'; do
               timeout 1 bash -c \"echo $w; [[ a == \\$(sleep 9) ]]\"; done > /dev/null
             printf '<%s>' $a \"$a\" \"$g\" ${u:-p q} \"${a/x/z}\"; [[ $a == x* ]] && echo ok",
            "<x><y><x  y><*><p><q><z  y>ok\n",
        ),
        (
            "printf 'a\\nb\\n' | while read -r l; do timeout 1 sleep 5; echo $l; done",
            "a\nb\n",
        ),
    ] {
        let out = run(&format!("{TICKER}{script}")).await;
        assert_eq!(out.stdout, stdout, "{script}: {}", out.stderr);
    }
}

/// What `timeout` stops leaves no nesting level behind: `$(...)` and prompts
/// failed after 32 of them.
#[tokio::test(start_paused = true)]
async fn timeout_leaves_no_nesting_level_behind() {
    for command in [
        "bash -c 'x=$(sleep 9)'",
        "f",
        "bash -c 'p=\"\\$(sleep 9)\"; : \"${p@P}\"'",
        "bash -c 'while sleep 9; do :; done'",
    ] {
        let script = format!(
            "f() {{ echo \"$(sleep 9)\"; }}; q='$(echo prompt)'\n\
             for i in {{1..40}}; do timeout 0.01 {command}; done\n\
             echo \"$(echo ok) ${{q@P}}\""
        );
        let result = Bash::new().exec(&script).await.expect(command);
        assert_eq!(result.stdout, "ok prompt\n", "{command}: {}", result.stderr);
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_keeps_stderr_where_it_was_sent() {
    for (script, stdout, stderr) in [
        ("timeout 1 bash -c 'echo e >&2; sleep 9'", "", "e\n"),
        ("x=$(timeout 1 bash -c 'echo e >&2; sleep 9')", "", "e\n"),
        ("timeout 1 bash -c 'echo e >&2; sleep 9' 2>&1", "e\n", ""),
        (
            "timeout 1 bash -c 'echo e >&2; sleep 9' 2>/dev/null",
            "",
            "",
        ),
        ("timeout 1 bash -c 'echo e >&2; sleep 9' | cat", "", "e\n"),
    ] {
        let out = run(script).await;
        assert_eq!(out.stdout, stdout, "{script}");
        assert_eq!(out.stderr, stderr, "{script}");
    }
}

/// A caller that takes the output as it comes gets all of it, once.
#[tokio::test(start_paused = true)]
async fn a_live_caller_gets_everything_once() {
    // A script, stdout, stderr.
    let cases = [
        // `timeout` drops a command that had set the caller's callback aside.
        (
            "timeout 1 bash -c '{ echo a; sleep 9; } > /tmp/o'; echo after",
            "after\n",
            "",
        ),
        (
            "timeout 1 bash -c 'x=$(sleep 9)'; echo after; timeout 1 eval '{ sleep 9; } 2>/tmp/o'; echo end",
            "after\nend\n",
            "",
        ),
        (
            "timeout 1 bash -c 'timeout 3 bash -c \"{ sleep 9; } >/tmp/o\"'; echo after",
            "after\n",
            "",
        ),
        (
            "timeout 9 bash -c 'echo a; echo e >&2'; echo b",
            "a\nb\n",
            "e\n",
        ),
        // The last stage has sent its own output when the pipeline ends.
        (
            "{ echo w >&2; echo 1; } | while read -r x; do echo $x; done; echo b",
            "1\nb\n",
            "w\n",
        ),
        (
            "{ echo w >&2; echo 1; sleep 1; echo 2; sleep 1; echo 3; } | while read -r x; do echo $x; break; done",
            "1\n",
            "w\n",
        ),
        (
            "cat /nofile | { echo a; echo e >&2; }",
            "a\n",
            "cat: /nofile: No such file or directory\ne\n",
        ),
        ("{ echo w >&2; echo 1; } | cat", "1\n", "w\n"),
        (
            "x=$({ echo w >&2; echo 1; } | while read -r x; do echo $x; done); echo $x",
            "1\n",
            "w\n",
        ),
        (
            "{ { echo w >&2; echo 1; } | while read -r x; do echo $x; done; } | while read -r y; do echo $y; done",
            "1\n",
            "w\n",
        ),
    ];
    for (script, stdout, stderr) in cases {
        let (out, err) = run_live(script).await;
        assert_eq!(out, stdout, "{script}");
        assert_eq!(sorted_lines(&err), sorted_lines(stderr), "{script}");
    }
}

/// Stages report in no fixed order.
fn sorted_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    lines
}

/// A file holds what was printed to it, also when the writer is stopped or
/// still at work. Bash writes at once; here it takes at most 0.1 s.
#[tokio::test(start_paused = true)]
async fn a_file_has_what_was_printed_to_it() {
    let cases = [
        // Stopped by `timeout`, in every kind of region.
        ("timeout 1 bash -c '{ echo a; sleep 9; } > o'; cat o", "a\n"),
        ("timeout 1 bash -c '(echo a; sleep 9) >> o'; cat o", "a\n"),
        (
            "timeout 1 bash -c 'for i in 1 2; do echo $i; sleep 0.6; done > o'; cat o",
            "1\n2\n",
        ),
        (
            "printf 'echo a; sleep 9' > s; chmod +x s; timeout 1 bash -c './s > o'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'f() { echo a; sleep 9; }; f > o'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'eval \"echo a; sleep 9\" > o'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'bash -c \"echo a; sleep 9\" > o'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'env A=1 bash -c \"echo a; sleep 9\" > o'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'timeout 5 bash -c \"echo a; sleep 9\" > o'; cat o",
            "a\n",
        ),
        // Below 0.1 s nothing was written early.
        (
            "timeout 0.05 bash -c '{ echo a; sleep 9; } > o'; cat o",
            "a\n",
        ),
        // Regions in regions, stages and substitutions.
        (
            "timeout 1 bash -c '{ echo a; { echo b; sleep 9; } > p; } > o'; cat o p",
            "a\nb\n",
        ),
        (
            "timeout 1 bash -c '{ echo a; { echo b; echo e >&2; sleep 9; } 2> p; } > o'; cat o p",
            "a\nb\ne\n",
        ),
        (
            "timeout 1 bash -c '{ { echo a; sleep 9; } > o; } | cat'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'x=$({ echo a; sleep 9; } > o)'; cat o",
            "a\n",
        ),
        (
            "timeout 1 bash -c 'timeout 5 bash -c \"{ echo a; sleep 9; } > o\"'; cat o",
            "a\n",
        ),
        // Stderr, alone and joined.
        (
            "timeout 1 bash -c '{ echo a; echo e >&2; sleep 9; } > o 2>&1'; cat o",
            "a\ne\n",
        ),
        (
            "timeout 1 bash -c '{ echo a; echo e >&2; sleep 9; } 2> o'; echo -; cat o",
            "a\n-\ne\n",
        ),
        (
            "timeout 1 bash -c 'echo x; { echo a; sleep 9; } 2> o'; echo -",
            "x\na\n-\n",
        ),
        (
            "x=$(timeout 1 bash -c 'echo x; { echo a; sleep 9; } 2> o'); echo $x",
            "x a\n",
        ),
        // What a region left behind does not stick to the shell.
        (
            "timeout 1 bash -c '{ echo a; sleep 9; } > o'; echo b; { echo c; } > p; echo d; cat o p",
            "b\nd\na\nc\n",
        ),
        // Not stopped: the file is as ever.
        (
            "timeout 9 bash -c '{ echo a; sleep 1; echo b; seq 3; } > o'; cat o",
            "a\nb\n1\n2\n3\n",
        ),
        (
            "timeout 9 bash -c '{ seq 50000; } > o'; wc -l < o; tail -n 1 o",
            "50000\n50000\n",
        ),
        (
            "timeout 9 bash -c '{ echo a; bash -c \"trap \\\"echo t\\\" EXIT; echo b\"; } > o'; cat o",
            "a\nb\nt\n",
        ),
        // Beside other commands.
        (
            "{ echo a; sleep 2; echo b; } > o & sleep 1; cat o; wait; cat o",
            "a\na\nb\n",
        ),
        (
            "printf 'echo a; sleep 2; echo b' > s; chmod +x s; ./s > o & sleep 1; cat o; wait; cat o",
            "a\na\nb\n",
        ),
        (
            "{ for i in 1 2 3; do echo $i; sleep 1; done; } > o & sleep 1.5; wc -l < o; kill %1; wait; wc -l < o",
            "2\n2\n",
        ),
    ];
    for (script, expected) in cases {
        assert_eq!(run(script).await.stdout, expected, "{script}");
        assert_eq!(run_live(script).await.0, expected, "live: {script}");
    }
}

/// The output a live caller was given, and the result: they must agree.
async fn run_live(script: &str) -> (String, String) {
    let taken = Arc::new(Mutex::new((String::new(), String::new())));
    let sink = Arc::clone(&taken);
    let result = Bash::new()
        .exec_streaming(
            script,
            Box::new(move |out, err| {
                let mut taken = sink.lock().unwrap();
                taken.0.push_str(&out.text_lossy());
                taken.1.push_str(&err.text_lossy());
            }),
        )
        .await
        .unwrap();
    let taken = taken.lock().unwrap().clone();
    assert_eq!(result.stdout, taken.0, "{script}");
    assert_eq!(
        sorted_lines(&result.stderr.text_lossy()),
        sorted_lines(&taken.1),
        "{script}"
    );
    taken
}

/// Four times the output of a pipe's buffer, through every kind of stage.
#[tokio::test]
async fn output_larger_than_the_pipe_is_complete() {
    for producer in [
        "bash -c 'seq 60000'",
        "timeout 100 bash -c 'seq 60000'",
        "x=$(timeout 100 seq 60000); echo \"$x\"",
        #[cfg(feature = "jq")]
        "seq 60000 | jq .",
        "seq 60000 | cat | sed ''",
        "seq 60000 | cat | awk 1",
        "seq 60000 | cat | awk '1; END { system(\"\") }'",
        "seq 60000 | cat | cut -c 1-",
        "seq 60000 | cat | tee /tmp/copy",
        "seq 60000 | cat | xargs -n 1000 printf '%s\\n'",
        "seq 60000 | cat | tee /tmp/copy > /dev/null; cat /tmp/copy",
        "seq 60000 | cat | sed -n 'w /tmp/copy'; cat /tmp/copy",
    ] {
        let out = run(&format!("{{ {producer}; }} | md5sum; seq 60000 | md5sum")).await;
        let sums: Vec<_> = out.stdout.lines().collect();
        assert_eq!(sums[0], sums[1], "{producer}: {}", out.stderr);
    }
}

/// The line tools read a file at once and a live pipe as it fills. Output,
/// messages, status and the files they write must not depend on that, nor on
/// where the pieces end, nor on whether the caller takes the output live.
#[tokio::test]
async fn line_tools_answer_the_same_however_input_arrives() {
    let inputs: [&[u8]; 14] = [
        b"",
        b"\n",
        b"\n\n\n",
        b"one",
        b"one two\nthree four\nfive six\n",
        b"one two\nthree four\nfive six",
        b"a,b,c\n\n\nd,e\nf\n\n",
        b"\n\na b\nc\n\n\n\nd\n",
        "h\u{e9}llo w\u{f6}rld\n\u{20ac}uro \u{1f600}\n".as_bytes(),
        b"\xff\xe9 x\nb\xe9\n",
        b"a\r\nb\r\nc",
        b"'q u' \"o t\" e\\ s \n x y\n",
        b"open 'quote\nz\n",
        b"a\0b c\0\0d",
    ];
    let tools = [
        "sed ''",
        "sed -n 2p",
        "sed '$d'",
        "sed -n '$='",
        "sed '$!N;P;D'",
        "sed 'N;s/\\n/+/'",
        "sed n\\;d",
        "sed 2q",
        "sed '2Q;s/./X/'",
        "sed '2,$s/^/> /'",
        "sed '/a/,/d/d'",
        "sed ':a;N;$!ba;s/\\n/,/g'",
        "sed 'a\\' -e tail",
        "sed -n 'w /tmp/w' -e 's/o/0/w /tmp/w2'",
        "sed 's/o/0/w /dev/stdout'",
        "sed -z 's/\\n/;/g'",
        "sed -s -n '$p' -",
        "sed --bad",
        "sed 's/(/'",
        "awk '{ print NR\": \" $0 }'",
        "awk 'END { print NR, $0 }'",
        "awk -F, '{ print $2 }'",
        "awk -v RS= '{ print NR \"[\" $0 \"]\" length(RT) }'",
        "awk -v RS=, '{ print NR \"[\" $0 \"]\" }'",
        "awk -v 'RS=\\r?\\n' '{ print NR \"[\" $0 \"]\" }'",
        "awk -v RS='[a-c]+' '{ print NR \"[\" $0 \"]\" RT }'",
        "awk 'NR == 1 { RS = \",\" } { print \"[\" $0 \"]\" }'",
        "awk 'NR == 2 { exit 3 } 1'",
        "awk '{ getline x; print x \"<\" $0 }'",
        "awk 'BEGIN { getline; print \"b\" $0 } { print }' - -",
        "awk 'BEGIN { while ((getline l < \"-\") > 0) print \"l\" l }'",
        "awk '{ print; print \"e\" > \"/dev/stderr\" }'",
        "awk '{ print | \"sort\" }'",
        "awk '{ system(\"echo s\" NR); print }'",
        "awk '{ print > \"/tmp/w\" } END { print \"end\" }'",
        "awk '{ printf \"%s\", substr($0, 2) }'",
        "awk '{ x = 1 / 0 }'",
        "awk '{'",
        "cat -n",
        "cat -A",
        "cat -bsE",
        "cat -s - -",
        "grep -n o",
        "grep -A 1 -b o",
        "grep -C 1 -e a -e e",
        "grep -v -B 2 a",
        "stdbuf -oL sed p",
        "cut -c 2-",
        "cut -b 1-3",
        "cut -d ' ' -f 2",
        "cut -s -d , -f 1 -",
        "cut -z -c 1",
        "cut",
        "head -n 2",
        "head -n 0",
        "head -c 9",
        "head -v -c 5 -",
        "head -n -1",
        "head -3",
        "tail -n 2",
        "tail -n +2",
        "tail -n +0",
        "tail -c +6",
        "tail -v -n +3",
        "tail -c 3",
        "uniq",
        "uniq -c",
        "uniq -d -",
        "uniq -u",
        "uniq -D",
        "uniq -cD",
        "uniq -z -f 1",
        "uniq -i -w 1",
        "uniq - /tmp/w",
        "nl",
        "nl -b a -s : -",
        "nl -l 2 -b a",
        "fold -w 3",
        "fold -s -w 4",
        "fold -b -w 2",
        "expand -t 3",
        "expand -i",
        "unexpand -a -t 2",
        "unexpand",
        "rev",
        "rev -",
        "paste",
        "paste - -",
        "paste -d , - /tmp/in -",
        "paste -s -d ,",
        "paste -z - -",
        "paste - /nodir/x",
        "numfmt --to=si",
        "numfmt --field=2",
        "strings",
        "strings -n 2 -t d",
        "strings -n 1 -t x -",
        "tee",
        "tee /tmp/w /tmp/w2",
        "tee -a /tmp/w",
        "tee /tmp/w /nodir/x",
        "comm - /tmp/in",
        "comm /tmp/in -",
        "comm -3 --total - /tmp/in2",
        "comm -z - /tmp/in2",
        "comm --check-order /tmp/in2 -",
        "comm --nocheck-order - /tmp/in2",
        "comm - -",
        "comm - /nodir/x",
        "join - /tmp/in",
        "join /tmp/in -",
        "join -a 1 -a 2 - /tmp/in2",
        "join -v 2 -i - /tmp/in2",
        "join --header -o auto -e x - /tmp/in2",
        "join -t , -1 2 --nocheck-order - /tmp/in2",
        "join --check-order - /tmp/in2",
        "join - -",
        "join - /nodir/x",
        "pr -h t -D d",
        "pr -h t -D d -l 13 +2",
        "pr -h t -D d -l 13 +1:1 -",
        "pr -t -n -d",
        "pr -t -2 -l 12",
        "pr -h t -D d -3 -a -n -l 14 -d",
        "pr -h t -D d -2 -l 13 -d -F",
        "pr -m -t - /tmp/in2",
        "pr -m -h t -D d -l 12 /tmp/in2 -",
        "od",
        "od -c",
        "od -A x -t x1z -v",
        "od -w3 -t o1 -",
        "od -j 5 -t d2",
        "od -N 5 -c",
        "od -S 2",
        "od -",
        "factor",
        "factor -h",
        "bc",
        "bc -l /tmp/in2",
        "bc -",
        "tr -s o",
        "tr -s a-z",
        "tr -s a-z x",
        "tr -cs a-z '\\n'",
        "tr -ds a o",
        "LC_ALL=C tr -s a-z x",
        "dd",
        "dd bs=3",
        "dd bs=2 count=3 skip=1",
        "dd obs=5 conv=ucase status=noxfer",
        "dd bs=4 conv=sync",
        "xargs",
        "xargs -n 2",
        "xargs -L 1",
        "xargs -I{} echo '<{}>'",
        "xargs -0 -n 1 echo x",
        "xargs -d '\\n' -n 1 echo x",
        "xargs -E three -n 1",
        "xargs -r -t echo",
        "xargs -n 1 -P 0 --process-slot-var=S bash -c 'echo $S $0'",
        "xargs -n 1 bash -c 'exit 255'",
        "xargs -n 1 bash -c 'echo $0; exit 3'",
        "xargs -n 1 nosuchcommand",
        "xargs -s 12 echo",
        "xargs -s 3 echo",
    ];
    let files = "cat /tmp/w /tmp/w2 2>/dev/null; rm -f /tmp/w /tmp/w2";
    let feed = "{ head -c 3 /tmp/in; tail -c +4 /tmp/in | head -c 4; tail -c +8 /tmp/in; }";
    for (at, input) in inputs.iter().enumerate() {
        let mut bash = Bash::new();
        bash.fs()
            .write_file("/tmp/in".as_ref(), input)
            .await
            .unwrap();
        bash.fs()
            .write_file("/tmp/in2".as_ref(), b"2\na 1\nb,2\none\n")
            .await
            .unwrap();
        for tool in tools {
            let whole = bash
                .exec(&format!("{tool} < /tmp/in; echo \"st $?\"; {files}"))
                .await
                .unwrap();
            let script = format!("{feed} | {tool}; echo \"st ${{PIPESTATUS[1]}}\"; {files}");
            let split = bash.exec(&script).await.unwrap();
            assert_eq!(
                (whole.stdout.as_bytes(), &*whole.stderr),
                (split.stdout.as_bytes(), &*split.stderr),
                "input {at}: {tool}"
            );
            let live = bash
                .exec_streaming(&script, Box::new(|_, _| {}))
                .await
                .unwrap();
            assert_eq!(
                whole.stdout.as_bytes(),
                live.stdout.as_bytes(),
                "live, input {at}: {tool}"
            );
            assert_eq!(
                sorted_lines(&whole.stderr.text_lossy()),
                sorted_lines(&live.stderr.text_lossy()),
                "live, input {at}: {tool}"
            );
        }
    }
}

/// What the reader has not asked for, or left behind.
#[tokio::test(start_paused = true)]
async fn line_tools_at_the_ends_of_a_live_pipe() {
    for (script, stdout) in [
        // They stop, and so does what feeds them.
        ("/tmp/tick | sed 2q; echo ${PIPESTATUS[@]}", "1\n2\n141 0\n"),
        (
            "/tmp/tick | awk 'NR == 2 { exit } 1'; echo ${PIPESTATUS[@]}",
            "1\n141 0\n",
        ),
        (
            "yes | awk '{ print NR }' | head -n 2; echo ${PIPESTATUS[@]}",
            "1\n2\n141 141 0\n",
        ),
        (
            "yes | awk '{ system(\"echo \" NR) }' | head -n 2; echo ${PIPESTATUS[@]}",
            "1\n2\n141 141 0\n",
        ),
        (
            "yes | sed s/y/n/ | head -n 1; echo ${PIPESTATUS[@]}",
            "n\n141 141 0\n",
        ),
        (
            "yes | tee /tmp/copy | cut -c 1 | head -n 1; echo ${PIPESTATUS[@]}",
            "y\n141 141 141 0\n",
        ),
        (
            "yes | xargs -n 1 | head -n 1; echo ${PIPESTATUS[@]}",
            "y\n141 141 0\n",
        ),
        (
            "/tmp/tick | head -n 2; echo ${PIPESTATUS[@]}",
            "1\n2\n141 0\n",
        ),
        ("/tmp/tick | head -n 0; echo ${PIPESTATUS[@]}", "141 0\n"),
        (
            "yes | nl -w 1 | tail -n +2 | uniq | head -n 1; echo ${PIPESTATUS[@]}",
            "2\ty\n141 141 141 141 0\n",
        ),
        (
            "yes | rev | fold | expand | head -n 1; echo ${PIPESTATUS[@]}",
            "y\n141 141 141 141 0\n",
        ),
        (
            "yes | unexpand | paste - - | strings -n 1 | head -n 1; echo ${PIPESTATUS[@]}",
            "y\ty\n141 141 141 141 0\n",
        ),
        (
            "{ echo 1; echo 2; sleep 1; echo 3; } | { head -n 1; echo -; cat; }",
            "1\n-\n3\n",
        ),
        // What counts its input leaves the rest too.
        (
            "for t in 'dd bs=1 count=2 status=none' 'xxd -p -l 2' 'od -A n -t x1 -N 2' 'mapfile -n 1 x'; do
               { echo a; echo b; sleep 1; echo c; } | { $t; cat; echo -; }
             done",
            "a\nb\nc\n-\n610a\nb\nc\n-\n 61 0a\nb\nc\n-\nb\nc\n-\n",
        ),
        (
            "yes | dd bs=1 count=2 status=none; echo ${PIPESTATUS[@]}",
            "y\n141 0\n",
        ),
        // Plain `xargs` waits for all of it.
        ("/tmp/tick | xargs", "1 2 3 4 5 6 7 8 9\n"),
        // `-p`: the files get the rest.
        (
            "/tmp/tick | tee -p /tmp/copy | head -n 1; wc -l < /tmp/copy",
            "1\n9\n",
        ),
        // A file operand: stdin stays for the next reader.
        (
            "printf 'a\\nb\\n' > /tmp/f; /tmp/tick | { sed 1q /tmp/f; awk 1 /tmp/f; cut -c 1 /tmp/f; head -n 1; }",
            "a\na\nb\na\nb\n1\n",
        ),
        (
            "echo x > /tmp/f; /tmp/tick | while read -r n; do sed -i s/x/y/ /tmp/f; echo $n; [ $n = 2 ] && break; done",
            "1\n2\n",
        ),
        // Files can be followed while the tool waits, and outlive `timeout`.
        (
            "/tmp/tick | tee /tmp/copy > /dev/null & sleep 11; cat /tmp/copy; kill %1",
            "1\n2\n",
        ),
        (
            "{ sleep 5; } | tee /tmp/copy & sleep 1; test -e /tmp/copy; echo $?",
            "0\n",
        ),
        (
            "timeout 15 bash -c '/tmp/tick | sed -n \"w /tmp/copy\"'; cat /tmp/copy",
            "1\n2\n",
        ),
        (
            "coproc sed -u 's/^/> /'; echo a >&${COPROC[1]}; read -r l <&${COPROC[0]}; echo \"$l\"; kill %1",
            "> a\n",
        ),
        ("/tmp/tick | sed 3q /dev/stdin", "1\n2\n3\n"),
        ("/tmp/tick | cat /dev/stdin | tail -n 1", "9\n"),
        ("/tmp/tick | grep 9 /dev/stdin", "9\n"),
    ] {
        let out = run(&format!("{TICKER}{script}")).await;
        assert_eq!(out.stdout, stdout, "{script}: {}", out.stderr);
    }
}

#[cfg(feature = "jq")]
mod jq {
    use super::*;

    /// `jq` reads a file at once and a live pipe value by value: the answers,
    /// the messages and the status must not depend on that.
    #[tokio::test]
    async fn answers_do_not_depend_on_how_input_arrives() {
        let inputs = [
            "",
            "\n\n",
            "1",
            "1 2 3\n4\n",
            "1\n\n\n2\n",
            "{\"a\":\n1}\n{\"a\":2}{\"a\":3}\n",
            "\"x\\\"[\\n\"\n[\"{\", \"}\"]\n",
            "[1,\n[2,\n3]\n]\n\"tail\"",
            "{\"a\":1}\n7\n{\"a\":2}\n",
            "1\n{bad\n2\n",
            "1\n{\"a\":\n",
            "]\n1\n",
            "null\nfalse\n",
            "false\n1\n",
            "\"é\"\r\n1\r\n",
        ];
        let programs = [
            ".",
            "-c .",
            ".a",
            "-c '.a?'",
            "-e .",
            "-r .",
            "-j .",
            "-c '[., input_line_number]'",
            "-s -c .",
            "-n '[inputs]' -c",
            "-c '[., input]'",
            "-R .",
            "-R -c '[., input_line_number]'",
            "-R 'input'",
            "'if . == 4 then halt_error else . end'",
            "'if . == 2 then halt else . end'",
            "-c --stream .",
            "--arg x 1 -c '[$x, .]'",
            "-c '$__loc__, .'",
            "'limit(1; repeat(.))'",
            "'.[]'",
            "'bad('",
        ];
        for (at, input) in inputs.iter().enumerate() {
            let mut bash = Bash::new();
            bash.fs()
                .write_file("/tmp/in".as_ref(), input.as_bytes())
                .await
                .unwrap();
            for program in programs {
                let whole = bash
                    .exec(&format!("jq {program} < /tmp/in; echo \"st $?\""))
                    .await
                    .unwrap();
                let split = bash
                    .exec(&format!(
                        "{{ head -c 3 /tmp/in; tail -c +4 /tmp/in | head -c 4; tail -c +8 /tmp/in; }} | jq {program}; echo \"st ${{PIPESTATUS[1]}}\""
                    ))
                    .await
                    .unwrap();
                assert_eq!(
                    (&*whole.stdout, &*whole.stderr),
                    (&*split.stdout, &*split.stderr),
                    "input {at} {input:?}: jq {program}"
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn head_stops_a_live_filter() {
        let out = run(
            "{ for i in 1 2 3 4 5 6 7 8 9; do echo $i; sleep 10; done; echo late >&2; } | jq --unbuffered '. * 2' | head -n 2",
        )
        .await;
        assert_eq!(out.stdout, "2\n4\n");
        assert_eq!(out.stderr, "");
    }

    /// One value that never ends is held to the memory limit.
    #[tokio::test]
    async fn an_endless_value_ends_at_the_limit() {
        let limits = ExecutionLimits::new().timeout(Duration::from_secs(5));
        let started = std::time::Instant::now();
        let out = Bash::builder()
            .limits(limits)
            .build()
            .exec("{ printf '['; yes 1, ; } | jq -c .[0]")
            .await;
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(out.map_or(true, |out| out.exit_code != 0));
    }
}

/// `bc` answers each line, also through a pipe, and `quit` leaves the rest.
#[tokio::test(start_paused = true)]
async fn a_running_bc_answers_line_by_line() {
    for (script, stdout) in [
        (
            "coproc bc; for e in 'x = 2 + 3' 'x * 2' '1 +' 'x ^ 3'; do echo \"$e\" >&${COPROC[1]}; done
             read -r a <&${COPROC[0]}; read -r b <&${COPROC[0]}; echo $a $b
             echo quit >&${COPROC[1]}; wait; echo $?",
            "10 125\n0\n",
        ),
        (
            "/tmp/tick | bc | while read -r n; do echo $n $SECONDS; [ $n = 2 ] && break; done",
            "1 0\n2 10\n",
        ),
        (
            "{ echo 1+1; echo quit; sleep 30; } | { bc; echo $SECONDS; }",
            "2\n0\n",
        ),
        (
            "/tmp/tick | dd bs=9 status=none | while read -r n; do echo $n $SECONDS; [ $n = 2 ] && break; done",
            "1 0\n2 10\n",
        ),
        ("yes a | tr -s a | dd obs=3 | head -c 4; echo ${PIPESTATUS[@]}", "a\na\n141 141 141 0\n"),
        ("yes 1+1 | bc | head -n 1; echo ${PIPESTATUS[@]}", "2\n141 141 0\n"),
        ("yes a | comm - /dev/null | head -n 1; echo ${PIPESTATUS[@]}", "a\n141 141 0\n"),
        ("yes a | join -a 1 - /dev/null | head -n 1; echo ${PIPESTATUS[@]}", "a\n141 141 0\n"),
        ("yes 6 | factor | od -c -v | pr -t | head -n 1 | wc -l", "1\n"),
        ("{ echo ab; sleep 1; echo c; } | { od -A n -N 2 -c; cat; }", "   a   b\n\nc\n"),
    ] {
        let out = run(&format!("{TICKER}{script}")).await;
        assert_eq!(&*out.stdout, stdout, "{script} {}", out.stderr);
    }
}

/// awk and its commands write to one place. The order is that of gawk 5.2,
/// where its own scheduling does not decide.
#[tokio::test(start_paused = true)]
async fn awk_runs_its_commands_beside_itself() {
    for (script, stdout) in [
        // What awk holds back comes after what its commands print.
        (
            "/tmp/tick | awk 'NR > 3 { exit } { print \"o\" $0; print | \"cat\" }'",
            "o1\n1\n2\n3\no2\no3\n",
        ),
        (
            "awk 'BEGIN { print \"b\\na\" | \"sort\"; print \"x\" }'",
            "a\nb\nx\n",
        ),
        (
            "awk 'BEGIN { print \"b\\na\" | \"sort\"; print \"x\"; close(\"sort\"); print \"y\" }'",
            "x\na\nb\ny\n",
        ),
        (
            "awk 'BEGIN { print \"k\" | \"cat\"; system(\"sleep 1; echo s\"); print \"e\" }'",
            "k\ns\ne\n",
        ),
        // What a command prints does not wait for the end of `system()`.
        (
            "awk 'BEGIN { print \"k\" | \"sleep 1; cat\"; system(\"echo r; sleep 3; echo s; exit 3\"); print \"e\" }'",
            "r\nk\ns\ne\n",
        ),
        (
            "awk 'BEGIN { print \"k\" | \"cat\"; print system(\"echo m >&2; exit 3\") }' 2>/dev/null",
            "k\n3\n",
        ),
        (
            "x=$(awk 'BEGIN { print \"a\"; print \"b\" | \"cat\"; close(\"cat\"); print \"c\" }'); echo $x",
            "a b c\n",
        ),
        // Status and bytes.
        (
            "awk 'BEGIN { print 1 | \"exit 3\"; print close(\"exit 3\") }'",
            "3\n",
        ),
        (
            "awk 'BEGIN { while (\"exit 3\" | getline); print close(\"exit 3\") }'",
            "3\n",
        ),
        (
            "awk 'BEGIN { \"yes\" | getline l; print l, close(\"yes\") }'",
            "y 141\n",
        ),
        (
            "awk 'BEGIN { print 1 | \"cat\"; exit 4 }'; echo $?",
            "1\n4\n",
        ),
        (
            "awk 'BEGIN { print \"z\" | \"gzip -n\" }' | gzip -dc",
            "z\n",
        ),
        // The command has left.
        (
            "/tmp/tick | awk '{ print | \"head -n 1\" } END { print \"end\" }' 2>&1; echo $?",
            "1\nawk: cmd. line:1: (FILENAME=- FNR=2) fatal: print to \"head -n 1\" failed: Broken pipe\n2\n",
        ),
        (
            "awk 'BEGIN { print 1 | \"yes\" }' | head -n 1; echo ${PIPESTATUS[1]}",
            "y\n0\n",
        ),
        // awk as the first stage, and nobody reads on.
        (
            "awk 'BEGIN { for (;;) print 1 }' | head -n 1; echo ${PIPESTATUS[0]}",
            "1\n141\n",
        ),
        (
            "awk 'BEGIN { for (;;) print 1; system(\"\") }' | head -n 1; echo ${PIPESTATUS[0]}",
            "1\n141\n",
        ),
        (
            "awk 'BEGIN { for (;;) { print 1; fflush() } }' | head -n 1; echo ${PIPESTATUS[0]}",
            "1\n141\n",
        ),
        // Many at once, many in a row.
        (
            "awk 'BEGIN { for (i = 0; i < 20; i++) print i | (\"cat; exit \" i) }' | sort -n | tail -n 1",
            "19\n",
        ),
        (
            "awk 'BEGIN { for (i = 0; i < 300; i++) { \"echo \" i | getline x; close(\"echo \" i) } print x }'",
            "299\n",
        ),
        (
            "seq 20000 | awk '{ print | \"cat\" }' | tail -n 1",
            "20000\n",
        ),
        // Stopped together with awk.
        (
            "timeout 5 awk 'BEGIN { print 1 | \"cat; sleep 100; echo late\" }'; echo $? $SECONDS",
            "1\n124 5\n",
        ),
        // In a function, a background job and a trap.
        (
            "f() { awk '{ print | \"sort -r\" }'; }; seq 2 | f; echo e",
            "2\n1\ne\n",
        ),
        ("awk 'BEGIN { print 1 | \"cat\" }' & wait; echo e", "1\ne\n"),
        (
            "trap 'awk \"BEGIN { print 5 | \\\"cat\\\" }\"' EXIT; echo hi",
            "hi\n5\n",
        ),
    ] {
        let out = run(&format!("{TICKER}{script}")).await;
        assert_eq!(&*out.stdout, stdout, "{script} {}", out.stderr);
    }
}

/// A shell that runs no jobs gives awk's commands their input at once.
#[tokio::test]
async fn awk_commands_without_jobs() {
    let mut bash = Bash::builder().concurrent_jobs(false).build();
    let out = bash
        .exec("seq 2 | awk '{ print | \"cat\" } END { \"echo 5\" | getline x; print x }'")
        .await
        .unwrap();
    assert_eq!(out.stdout, "5\n1\n2\n", "{}", out.stderr);
}

/// What goes to both streams arrives in the order in which it was written.
#[tokio::test]
async fn both_streams_arrive_in_order() {
    let seen = Arc::new(Mutex::new(String::new()));
    let sink = |slow: bool| {
        let seen = Arc::clone(&seen);
        move |bytes: Vec<u8>| {
            let seen = Arc::clone(&seen);
            async move {
                if slow {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                seen.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&bytes));
                Ok(())
            }
        }
    };
    let mut bash = Bash::new();
    bash.execute(
        "echo a >&2; echo b; echo c >&2; echo d; seq 2 | tee /dev/stderr >/dev/null; echo e
         awk 'BEGIN { print \"f\" | \"cat 1>&2\"; close(\"cat 1>&2\"); print \"g\" }'; echo h >&2",
    )
    .stdout_fn(sink(false))
    .stderr_fn(sink(true))
    .await
    .unwrap();
    assert_eq!(*seen.lock().unwrap(), "a\nb\nc\nd\n1\n2\ne\nf\ng\nh\n");
}

/// A filter that reads its input itself, or prints without end. In real time:
/// it runs on a thread, for which the paused clock does not wait.
#[cfg(all(feature = "jq", not(target_family = "wasm")))]
#[tokio::test]
async fn jq_answers_while_it_reads() {
    let run = async |script: &str| {
        let started = std::time::Instant::now();
        let out = Bash::new().exec(script).await.unwrap();
        (out, started.elapsed())
    };
    // The second line comes long after the test would have to end.
    for tool in [
        "jq --unbuffered -n input",
        "jq --unbuffered -n inputs",
        "jq --unbuffered -n 'input, input'",
        "jq --unbuffered -n 'first(inputs)'",
        "jq --unbuffered -n 'foreach inputs as $x (0; . + $x)'",
        "jq --unbuffered -c --stream '.[1]'",
        "jq --unbuffered -nR 'inputs | tonumber'",
        "jq --unbuffered 'range(1; . + 1)'",
        "jq --unbuffered -n 'inputs | debug' 2>&1 >/dev/null | sed -u 's/[^1]//g'",
    ] {
        let script =
            format!("{{ echo 1; sleep 20; echo 2; }} | {tool} | {{ read -r l; echo $l; exit; }}");
        let tail = "exec 2>/dev/null";
        let (out, _) = tokio::time::timeout(
            Duration::from_secs(15),
            run(&format!(
                "{tail}; timeout 1 bash -c '{}'",
                script.replace('\'', "'\\''")
            )),
        )
        .await
        .expect(tool);
        assert_eq!(out.stdout, "1\n", "{tool}: {}", out.stderr);
    }
    for (script, stdout) in [
        ("seq 9 | jq -n '[inputs]' -c", "[1,2,3,4,5,6,7,8,9]\n"),
        (
            "seq 30000 | jq -n 'reduce inputs as $x (0; . + $x)'",
            "450015000\n",
        ),
        ("seq 9000 | jq -n inputs | tail -n 1", "9000\n"),
        ("printf '1 2' | jq -n inputs", "1\n2\n"),
        ("printf '1 x' | jq -n inputs; echo $?", "1\n5\n"),
        ("printf '' | jq -n input 2>/dev/null; echo $?", "5\n"),
        ("printf '1 2 3' | jq 'input'; echo $?", "2\n5\n"),
        (
            "seq 2 | jq -en 'inputs | false'; echo $?",
            "false\nfalse\n1\n",
        ),
        ("seq 3 | jq -n 'inputs | halt_error'; echo $?", "5\n"),
        (
            "f=a; seq 2 | jq -cn --arg f $f '[$f, inputs]'",
            "[\"a\",1,2]\n",
        ),
        ("seq 2 | jq -c --stream .", "[[],1]\n[[],2]\n"),
        (
            "jq -n 'repeat(1)' | head -n 1; echo ${PIPESTATUS[@]}",
            "1\n141 0\n",
        ),
        (
            "yes 1 | jq -n inputs | head -n 1; echo ${PIPESTATUS[@]}",
            "1\n141 141 0\n",
        ),
        ("echo 7 | jq 'repeat(.)' | head -n 1", "7\n"),
        ("echo 7 > /tmp/7; jq 'repeat(.)' /tmp/7 | head -n 1", "7\n"),
    ] {
        let (out, _) = run(script).await;
        assert_eq!(&*out.stdout, stdout, "{script}: {}", out.stderr);
    }
}

/// THREAT[TM-DOS-164]: a filter on a thread ends with its command, keeps the
/// limits, and more of them than there are threads still answer.
#[cfg(all(feature = "jq", not(target_family = "wasm")))]
#[tokio::test]
async fn jq_threads_are_bounded() {
    let mut bash = Bash::new();
    let many = "| jq -n inputs ".repeat(48);
    let out = bash.exec(&format!("seq 2 {many}")).await.unwrap();
    assert_eq!(out.stdout, "1\n2\n", "{}", out.stderr);
    for filter in [
        "repeat(1) | empty",
        "[repeat(1)]",
        "def f: f; f",
        "[inputs] | repeat(.) | empty",
    ] {
        let started = std::time::Instant::now();
        let script = format!("seq 2 | timeout 0.3 jq -n '{filter}' | cat; echo ${{PIPESTATUS[1]}}");
        let out = bash.exec(&script).await.unwrap();
        assert!(
            ["124\n", "5\n"].contains(&&*out.stdout),
            "{filter}: {out:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10), "{filter}");
    }
    // jq prints up to a quarter of the memory limit: 64 MB take it long.
    let limits = ExecutionLimits::new()
        .max_stdout_bytes(100_000)
        .max_live_intermediate_bytes(4_000_000);
    let mut bash = Bash::builder().limits(limits).build();
    for script in [
        "jq -n 'repeat(1)' | tail -n 1; echo ${PIPESTATUS[0]}",
        "echo 1 | jq -n 'input | repeat(.)' > /tmp/o; echo $?",
        "awk 'BEGIN { for (;;) print 1 }' > /tmp/o 2>/dev/null; echo $?",
    ] {
        let out = bash.exec(script).await.unwrap();
        let status = out.stdout.trim_start_matches("1\n");
        assert!(["2\n", "5\n"].contains(&status), "{script}: {out:?}");
    }
    // All of them have given their thread back.
    let out = bash.exec("seq 2 | jq -n inputs").await.unwrap();
    assert_eq!(out.stdout, "1\n2\n", "{}", out.stderr);
}

/// A stage that waits must not hold up the stages after it. The number is the
/// second at which bash prints each line, and the one at which it is done.
#[tokio::test(start_paused = true)]
async fn a_stage_that_waits_does_not_hold_up_the_others() {
    for (script, printed, total) in [
        ("sleep 10 | now a", "a@0", 10),
        ("/bin/sleep 10 | now a", "a@0", 10),
        ("sleep 10 | now a | { cat; now b; }", "a@0 b@0", 10),
        ("echo x | sleep 10 | now a", "a@0", 10),
        ("sleep 10 | sleep 10 | sleep 10; now a", "a@10", 10),
        ("sleep 10 | cat | now a", "a@0", 10),
        ("sleep 10 | true; now a", "a@10", 10),
        ("sleep 10 | { cat; now a; }", "a@10", 10),
        ("{ sleep 10; echo z; } | { sort | now a; }", "a@0", 10),
        ("{ sleep 10; } | { read x | now a; }", "a@0", 10),
        ("{ sleep 10; } | { mapfile | now a; }", "a@0", 10),
        ("echo $(sleep 10) | now a", "a@0", 10),
        ("x=$(sleep 10) | now a", "a@0", 10),
        ("slow | now a", "a@0", 10),
        ("slow | cat", "slow", 10),
        // A `Builtin` gets its input as a whole, so the second starts later.
        ("slow | slow; now a", "slow a@20", 20),
        (
            "sleep 10 | (exit 3) | sleep 5; echo ${PIPESTATUS[@]}",
            "0 3 0",
            10,
        ),
    ] {
        let mut bash = Bash::builder().builtin("slow", Box::new(Slow)).build();
        bash.exec("now() { echo $1@$((SECONDS - S)); }")
            .await
            .unwrap();
        let start = tokio::time::Instant::now();
        let result = bash.exec(&format!("S=$SECONDS; {script}")).await.unwrap();
        let printed_here: Vec<_> = result.stdout.split_whitespace().collect();
        assert_eq!(printed_here.join(" "), printed, "{script}");
        assert_eq!(result.stderr, "", "{script}");
        assert_eq!(start.elapsed().as_secs(), total, "{script}");
    }
}

/// A command of the host that takes ten seconds.
struct Slow;

#[async_trait::async_trait]
impl bashkit::Builtin for Slow {
    async fn execute(&self, _ctx: bashkit::BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok(ExecResult::ok("slow\n".to_string()))
    }
}
