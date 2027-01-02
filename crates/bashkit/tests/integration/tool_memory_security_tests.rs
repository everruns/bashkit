//! THREAT[TM-DOS-167]: what the shell and its tools build from text is limited,
//! not only the text. One dense 8 MB program took `sed` to 3.5 GB, `grep -f` to
//! 3 GB and `python3` to 2 GB, and each job that ran one added as much.

use bashkit::{Bash, ExecResult, ExecutionLimits, MemoryLimits};

/// A request in which running tools may take 4 MB together.
async fn small(script: &str) -> Result<ExecResult, String> {
    let limits = ExecutionLimits::new().max_live_intermediate_bytes(1_000_000);
    let builder = Bash::builder().limits(limits);
    #[cfg(feature = "python")]
    let builder = builder.python().env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1");
    #[cfg(feature = "typescript")]
    let builder = builder.typescript();
    builder
        .build()
        .exec(script)
        .await
        .map_err(|e| e.to_string())
}

/// `/in` is `unit` repeated to about 260 KB.
fn input(unit: &str) -> String {
    format!(
        "u=$'{unit}'; while ((${{#u}} < 1000)); do u=$u$u; done
         for i in {{1..8}}; do u=$u$u; done; printf %s \"$u\" > /in; u=
        "
    )
}

const FULL: &str = "memory limit (4000000 bytes) exceeded";

/// (tool, unit of its input, command)
const DENSE: &[(&str, &str, &str)] = &[
    ("sed program", "s/a/b/;", "echo a | sed -f /in"),
    ("sed without regexes", "p;", "echo a | sed -n -f /in"),
    ("sed lines", "a\\n", "sed p /in"),
    (
        "awk program",
        "x=1;",
        "{ echo 'BEGIN {'; cat /in; echo '}'; } > /prog; awk -f /prog",
    ),
    ("make", "a:b\\n", "make -f /in all"),
    ("diff", "a\\n", "echo b | diff /in -"),
    ("csv", "a,b\\n", "csv count /in"),
    ("column", "a b\\n", "column -t /in"),
    ("shuf", "a\\n", "shuf /in"),
    ("dotenv", "A=1\\n", "dotenv -f /in"),
    ("tomlq", "a=1\\n", "tomlq a /in"),
    ("tsort", "a b\\n", "tsort /in"),
    ("patch", "+b\\n", "patch < /in"),
    ("fmt", "a\\n", "fmt /in"),
    ("mapfile", "a\\n", "mapfile x < /in"),
    ("read -a", "a ", "read -a x < /in"),
    ("xargs", "a ", "xargs echo < /in"),
    ("sort", "a\\n", "cat /in /in > /two; sort /two"),
    #[cfg(feature = "jq")]
    ("yq", "- a\\n", "yq length /in"),
    #[cfg(feature = "python")]
    ("python3", "x=1;", "python3 /in"),
    #[cfg(feature = "typescript")]
    ("ts", "x=1;", "ts /in"),
];

#[tokio::test]
async fn dense_input_fails_the_tool_and_not_the_script() {
    for (tool, unit, command) in DENSE {
        let script = format!("{}{command} >/dev/null; echo status $?", input(unit));
        let r = small(&script)
            .await
            .unwrap_or_else(|e| panic!("{tool}: {e}"));
        assert!(r.stderr.contains(FULL), "{tool}: {}", r.stderr);
        assert_ne!(r.stdout, "status 0\n", "{tool}");
        assert!(r.stdout.starts_with("status "), "{tool}: {}", r.stdout);
    }
}

#[tokio::test]
async fn the_same_tools_take_ordinary_input() {
    for (tool, unit, command) in DENSE {
        // 2 KB instead of 260 KB.
        let script = input(unit).replace("{1..8}", "1");
        let r = small(&format!("{script}{command} >/dev/null"))
            .await
            .unwrap_or_else(|e| panic!("{tool}: {e}"));
        assert!(!r.stderr.contains("memory limit"), "{tool}: {}", r.stderr);
    }
}

#[tokio::test]
async fn running_tools_share_the_limit_and_give_it_back() {
    // Each program takes 2.6 MB.
    let awk = "p='x=1;'; for i in {1..13}; do p=$p$p; done
               run() { awk \"BEGIN { $p; while ((\\\"sleep 0.3\\\" | getline l) > 0); print \\\"ok\\\" }\"; }";
    let r = small(&format!("{awk}; run & run & run & wait"))
        .await
        .unwrap();
    assert_eq!(r.stdout, "ok\n", "{}", r.stderr);
    assert_eq!(r.stderr.matches(FULL).count(), 2, "{}", r.stderr);

    let r = small(&format!("{awk}; run; run; run & wait; run"))
        .await
        .unwrap();
    assert_eq!(r.stdout, "ok\n".repeat(4), "{}", r.stderr);
}

#[tokio::test]
async fn awk_values_share_it_too() {
    // 0.7 MB for each, under the limit of one `awk`.
    let run = "run() { awk 'BEGIN { for (i = 0; i < 9; i++) x = x \"xxxxxxxxxx\"
                 for (i = 0; i < 9; i++) x = x x; for (i = 0; i < 8; i++) a[i] = x x
                 while ((\"sleep 0.3\" | getline l) > 0); print \"ok\" }'; }";
    let r = small(&format!("{run}; run")).await.unwrap();
    assert_eq!(r.stdout, "ok\n", "{}", r.stderr);
    let r = small(&format!(
        "{run}; for i in 1 2 3 4 5 6 7 8; do run & done; wait"
    ))
    .await
    .unwrap();
    let ok = r.stdout.lines().count();
    assert!((1..8).contains(&ok), "{ok}: {}", r.stderr);
    assert!(r.stderr.contains(FULL), "{}", r.stderr);
}

#[tokio::test]
async fn long_patterns_are_refused_before_they_are_compiled() {
    let long = "p=aaaaaaaaaa; for i in {1..15}; do p=$p$p; done; printf %s \"$p\" > /in";
    for command in [
        "echo a | grep -f /in",
        "echo a | grep -E -f /in",
        "echo a | grep -F -f /in",
        "echo a | grep -P -f /in",
        "echo a > /a; rg -f /in /a",
        "expr a : \"$p\"",
        "echo a | sed \"s/$p/b/\"",
        "echo a | awk \"/$p/\"",
        #[cfg(feature = "jq")]
        "echo '\"a\"' | jq --rawfile p /in 'test($p)'",
    ] {
        let r = Bash::new()
            .exec(&format!("{long}; {command}; echo status $?"))
            .await
            .unwrap();
        assert!(
            r.stdout.starts_with("status ") && r.stdout != "status 0\n",
            "{command}: {}",
            r.stdout
        );
        let error = r.stderr.to_lowercase();
        assert!(
            error.contains("too big") || error.contains("size limit"),
            "{command}: {}",
            &error[..error.len().min(300)]
        );
    }
}

#[tokio::test]
async fn compiled_regexes_of_a_program_are_counted() {
    let regexes = |n: usize, one: &str| {
        (0..n)
            .map(|i| one.replace('#', &i.to_string()))
            .collect::<String>()
    };
    // Each pattern is short and takes over a megabyte.
    for command in [
        format!("echo a | sed -E '{}'", regexes(8, "/(a{1,500}#){1,20}/d;")),
        format!(
            "echo a | awk '{}'",
            regexes(8, "/(a{1,500}#){1,20}/{print}")
        ),
    ] {
        let r = small(&command).await.unwrap();
        assert!(r.stderr.contains(FULL), "{}", r.stderr);
    }
    let common = regexes(50, "s/^[0-9]{4}-[0-9]{2} item# *= *[a-z_]+$/x/;");
    let r = small(&format!("echo a | sed -E '{common}'")).await.unwrap();
    assert_eq!(r.stdout, "a\n", "{}", r.stderr);
}

#[tokio::test]
async fn words_of_running_commands_are_counted() {
    // 1.2 MB of words in each job, by a small variable.
    let x = "x=xxxxxxxxxx; for i in {1..11}; do x=$x$x; done
             y=yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy; f() { sleep 0.3; }";
    for body in [
        "f \"${x//x/$y}\"",
        "case ${x//x/$y} in *) sleep 0.3;; esac",
        "[[ ${x//x/$y} == $(sleep 0.3) ]]; :",
        "z=${x//x/$y}$(sleep 0.3); z=",
        "f {1..18000}",
        "for i in {1..18000}; do sleep 0.3; break; done",
        "echo {1..18000} $(sleep 0.3) >/dev/null",
    ] {
        let job = format!("{{ {body}; echo ok; }}");
        let r = small(&format!("{x}; {job}; {job}; {job}; {job}"))
            .await
            .unwrap_or_else(|e| panic!("{body}: {e}"));
        assert_eq!(r.stdout, "ok\n".repeat(4), "{body}: {}", r.stderr);

        let r = small(&format!(
            "{x}; for j in 1 2 3 4 5 6 7 8; do {job} & done; wait"
        ))
        .await
        .unwrap_or_else(|e| panic!("{body}: {e}"));
        let ok = r.stdout.lines().count();
        assert!((1..8).contains(&ok), "{body}: {ok} {}", r.stderr);
        assert!(r.stderr.contains("expanded words"), "{body}: {}", r.stderr);
    }
}

/// 16,000 commands in 32 KB, about 5 MB once parsed. The least that parsed
/// code may take in all is 16 MB.
const CODE: &str = "c=':;'; for i in {1..13}; do c=$c$c; done; c=\"$c$c\"; c=${c:0:32000}";

async fn strict(script: &str) -> Result<ExecResult, String> {
    Bash::builder()
        .memory_limits(MemoryLimits::new().max_function_body_bytes(300_000))
        .build()
        .exec(&format!("{CODE}\n{script}"))
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn parsed_functions_are_counted_by_their_size_in_memory() {
    let error = strict("for i in {1..6}; do eval \"f$i() { $c }\"; done")
        .await
        .unwrap_err();
    assert!(error.contains("parsed code byte limit"), "{error}");
    // Replaced and removed functions no longer count.
    let r = strict(
        "for i in {1..6}; do eval \"f() { $c }\"; done
         for i in {1..6}; do eval \"g$i() { $c }\"; unset -f g$i; done; echo ok",
    )
    .await
    .unwrap();
    assert_eq!(r.stdout, "ok\n", "{}", r.stderr);
}

#[tokio::test]
async fn parsed_code_of_jobs_is_counted() {
    for body in [
        "eval \"sleep 0.5; return 0; $c\"",
        "source /code",
        "bash -c \"sleep 0.5; exit; $c\"",
    ] {
        let run = format!("run() {{ {body}; }}; echo \"sleep 0.5; return 0; $c\" > /code");
        let r = strict(&format!(
            "{run}; for i in 1 2 3 4 5 6 7 8; do {{ run && echo ok; }} & done; wait; echo end"
        ))
        .await
        .unwrap();
        let ok = r.stdout.matches("ok").count();
        assert!((1..8).contains(&ok), "{body}: {ok} {}", r.stderr);
        assert!(r.stdout.ends_with("end\n"), "{body}: {}", r.stdout);
        assert!(
            r.stderr.contains("parsed code byte limit"),
            "{body}: {}",
            r.stderr
        );
        // One after the other they fit.
        let r = strict(&format!(
            "{run}; for i in 1 2 3 4 5; do run; done; echo end"
        ))
        .await
        .unwrap();
        assert_eq!(r.stdout, "end\n", "{body}: {}", r.stderr);
    }
}
