//! No command may drop an option that it does not know.
//!
//! `curl -fsSL URL` once answered nothing with status 0, because curl skipped
//! options that it could not read, and a survey found the same in some twenty
//! other commands. This runs every builtin with options that no tool has, so a
//! new command cannot bring the fault back.

use bashkit::Bash;
use std::time::Duration;

/// Commands that take such a word for something else, each with the reason.
/// A command whose real counterpart rejects unknown options does not belong
/// here: fix the command.
const EXEMPT: &[(&str, &str)] = &[
    (":", "ignores its arguments"),
    ("assert", "a non-empty word is a true expression"),
    ("echo", "prints them"),
    ("false", "ignores its arguments"),
    (
        "less",
        "names them on stderr and shows the file, as the real one",
    ),
    ("let", "arithmetic: --x is a decrement"),
    ("true", "ignores its arguments"),
];

/// Whether `name` fails and says something for each option that no tool has.
async fn faults(name: &str) -> Vec<String> {
    let mut faults = Vec::new();
    for option in ["--no-such-option", "-%"] {
        // Some builtins only read their options in a function or a loop.
        let script =
            format!("echo x > f; t() {{ for i in 1; do {name} {option} f </dev/null; done; }}; t");
        let mut bash = Bash::new();
        let run = tokio::time::timeout(Duration::from_secs(10), bash.exec(&script));
        let Ok(result) = run.await else {
            faults.push(format!("{name} {option}: did not end"));
            continue;
        };
        let result = result.unwrap_or_else(|e| panic!("{script}: {e}"));
        if result.exit_code == 0 || result.stderr.is_empty() {
            faults.push(format!(
                "{name} {option}: status {}, stderr {:?}",
                result.exit_code,
                result.stderr.to_string()
            ));
        }
    }
    faults
}

#[tokio::test]
async fn unknown_options_are_errors_in_every_command() {
    let mut found = Vec::new();
    for name in Bash::new().builtin_names() {
        if !EXEMPT.iter().any(|(exempt, _)| *exempt == name) {
            found.extend(faults(&name).await);
        }
    }
    assert!(
        found.is_empty(),
        "options skipped without a word:\n{}",
        found.join("\n")
    );
}

/// The list above must not hide a command that does reject them.
#[tokio::test]
async fn exemptions_are_needed() {
    let names = Bash::new().builtin_names();
    for (name, _) in EXEMPT {
        assert!(names.iter().any(|known| known == name), "{name}");
        assert!(
            !faults(name).await.is_empty(),
            "{name}: take it off the list"
        );
    }
}

/// Options that these commands dropped before, or read as something else.
#[tokio::test]
async fn options_that_were_skipped() {
    // script, status, stdout, and a part of stderr
    let cases: &[(&str, i32, &str, &str)] = &[
        ("timeout --signal XX 5 true", 125, "", "invalid signal"),
        ("timeout --signal TERM -k 1 5 echo a", 0, "a\n", ""),
        ("timeout --kill-after=1 5 echo a", 0, "a\n", ""),
        ("env --x=1 echo a", 125, "", "unrecognized option"),
        ("env -i A=1 printenv -0 A | od -An -c", 0, "   1  \\0\n", ""),
        ("mkdir -m 700 d; stat -c %a d; ls", 0, "700\nd\n", ""),
        ("mkdir -m 9 d", 1, "", "invalid mode '9'"),
        (
            "mkdir -pv a/b",
            0,
            "mkdir: created directory 'a'\nmkdir: created directory 'a/b'\n",
            "",
        ),
        (
            "mkdir -p a/b; echo x > a/b/f; rm -rv a",
            0,
            "removed 'a/b/f'\nremoved directory 'a/b'\nremoved directory 'a'\n",
            "",
        ),
        (
            "mkdir a; echo x > a/f; cp -rv a b; cp -v a/f c",
            0,
            "'a' -> 'b'\n'a/f' -> 'b/f'\n'a/f' -> 'c'\n",
            "",
        ),
        (
            "echo a > f; chown --reference=no f",
            1,
            "",
            "failed to get attributes",
        ),
        ("echo a > f; chown --reference=f f", 0, "", ""),
        ("echo a,b | cut -d, -f x", 1, "", "invalid field value 'x'"),
        (
            "echo a,b | cut -d, -f 2-1",
            1,
            "",
            "invalid decreasing range",
        ),
        ("echo a | cut -c 0", 1, "", "numbered from 1"),
        ("echo a > f; file -b --mime-type f", 0, "text/plain\n", ""),
        ("echo a > f; stat --printf %s f", 0, "2", ""),
        (
            "echo a > f; md5sum --status f",
            1,
            "",
            "meaningful only when verifying",
        ),
        (
            "echo a > f; { md5sum f; echo junk; } > s; md5sum -c --strict --quiet s",
            1,
            "",
            "improperly formatted",
        ),
        (
            "echo a > f; md5sum f > s; rm f; md5sum -c --ignore-missing s",
            1,
            "",
            "no file was verified",
        ),
        ("ps -o pid,nope", 1, "", "unknown user-defined format"),
        ("ps -eo pid= | head -1", 0, "1\n", ""),
        ("ps -C nope -o pid=", 1, "", ""),
        ("yes -x", 1, "", "invalid option"),
        ("watch --nope true", 1, "", "unrecognized option"),
        (
            "cd /; pushd /tmp >/dev/null; dirs +1; dirs -0",
            0,
            "/\n/\n",
            "",
        ),
        (
            "cd /; pushd /tmp >/dev/null; pushd +1; pwd",
            0,
            "/ /tmp\n/\n",
            "",
        ),
        (
            "cd /; pushd -n /tmp; pwd; popd -n; pwd",
            0,
            "/ /tmp\n/\n/\n/\n",
            "",
        ),
        ("dirs +9", 1, "", "directory stack"),
        ("dirs -a", 2, "", "invalid number"),
        ("read -i text a <<< b; echo $a", 0, "b\n", ""),
        (
            "read -u x a",
            1,
            "",
            "invalid file descriptor specification",
        ),
        ("getopts -% a", 2, "", "invalid option"),
        ("let -- 1+1", 0, "", ""),
        ("printf 'a b\\n' > ./-l; wc -w -- -l", 0, "2 -l\n", ""),
        ("pwd -x", 2, "", "invalid option"),
        ("hostname --nope", 255, "", ""),
        ("id -un -g -u", 1, "", ""),
        ("echo a > f; less -x 4 f", 0, "a\n", ""),
    ];
    let mut faults = Vec::new();
    for (script, status, stdout, stderr) in cases {
        let result = Bash::new()
            .exec(&format!("mkdir /w; cd /w; {script}"))
            .await
            .unwrap();
        let (out, err) = (result.stdout.to_string(), result.stderr.to_string());
        let says = if stderr.is_empty() {
            *status != 0 || err.is_empty()
        } else {
            err.contains(stderr)
        };
        if result.exit_code != *status || out != *stdout || !says {
            faults.push(format!(
                "{script}\n  status {}, stdout {out:?}, stderr {err:?}",
                result.exit_code
            ));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}
