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
        "/tmp/tick | jq .",
        #[cfg(feature = "jq")]
        "/tmp/tick | cat | jq --unbuffered -c '. as $x | $x'",
        "/tmp/tick | sed 's/x/y/'",
        "/tmp/tick | sed -n '/x/!p'",
        "/tmp/tick | awk '{ print $1 }'",
        "/tmp/tick | awk '{ print $1; system(\"\") }'",
        "/tmp/tick | awk '{ system(\"echo \" $1) }'",
        "/tmp/tick | awk 'BEGIN { while ((getline l < \"-\") > 0) print l }'",
        "/tmp/tick | cut -c 1",
        "/tmp/tick | tee /tmp/copy",
        "/tmp/tick | tee /dev/stderr 2>/dev/null",
        "/tmp/tick | xargs -n 1",
        "/tmp/tick | xargs -I{} echo {}",
        "/tmp/tick | xargs -L 1 echo",
        "timeout 100 bash -c '/tmp/tick | tee /tmp/copy | sed s/x/y/ | cut -d, -f1'",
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
        "cut -c 2-",
        "cut -b 1-3",
        "cut -d ' ' -f 2",
        "cut -s -d , -f 1 -",
        "cut -z -c 1",
        "cut",
        "tee",
        "tee /tmp/w /tmp/w2",
        "tee -a /tmp/w",
        "tee /tmp/w /nodir/x",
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
            "{ for i in 1 2 3 4 5 6 7 8 9; do echo $i; sleep 10; done; echo late >&2; } | jq '. * 2' | head -n 2",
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
