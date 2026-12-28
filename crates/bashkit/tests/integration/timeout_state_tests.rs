//! A command that is cut off leaves the shell as it was.
//!
//! Decisions:
//! - What comes after it is compared with a shell in which nothing was cut off.
//!   New state of the shell is one more line in `AFTER`; nobody has to guess
//!   which command leaves it behind.
//! - Each command is cut off 20 times: a count that stays shows only at its
//!   limit.
//! - The clock is paused, so nothing really waits.

use bashkit::{Bash, ExecOptions};
use std::time::Duration;

/// Each still runs when its time is up.
const CUT_OFF: &[&str] = &[
    "command sleep 5",
    "command builtin command sleep 5",
    "bash -c 'sleep 5'",
    "bash -c 'command sleep 5; :'",
    "bash -ic 'sleep 5' 2> /dev/null",
    "bash -s <<< 'sleep 5'",
    "bash -c 'echo $(sleep 5)'",
    "bash -c 'echo ${x:-$(sleep 5)}'",
    "bash -c 'echo \"${x:-$(sleep 5)}\"'",
    "bash -c 'x=a; echo ${x/a/$(sleep 5)}'",
    "bash -c '[[ $(sleep 5) ]]'",
    "bash -c '(( $(sleep 5) ))'",
    "bash -c 'case a in $(sleep 5)) ;; esac'",
    "bash -c 'a=($(sleep 5))'",
    "bash -c 'declare -A a=([$(sleep 5)]=1)'",
    "bash -c 'x=1 y=$(sleep 5) env'",
    "bash -c 'x=1 sleep 5'",
    "bash -c 'cat <<< $(sleep 5)'",
    "bash -c 'cat <<END\n$(sleep 5)\nEND'",
    "bash -c 'f() { local x=1; sleep 5; }; f'",
    "bash -c 'eval \"sleep 5\"'",
    "bash -c 'trap \"sleep 5\" EXIT'",
    "bash -c 'trap \"sleep 5\" DEBUG; :'",
    "bash -c 'trap \"sleep 5\" ERR; false'",
    "bash -c 'for i in 1 2; do sleep 5; done'",
    "bash -c 'while read x; do sleep 5; done <<< a'",
    "bash -c 'select x in a b; do sleep 5; done <<< 1' 2> /dev/null",
    "bash -c 'coproc { sleep 5; }; read -u ${COPROC[0]} x'",
    "bash -c 'cat <(sleep 5)'",
    "bash -c 'sleep 5 | cat'",
    "bash -c '{ echo a; sleep 5; } > o'",
    "bash -c 'exec > /dev/null 2>&1; sleep 5'",
    "bash -c 'xargs sleep <<< 5'",
    "bash -c 'find / -maxdepth 0 -exec sleep 5 \\;'",
    "bash -c 'env A=1 sleep 5'",
    "bash -c 'set -x; echo $(sleep 5)' 2> /dev/null",
    "bash -c 'cd /tmp; x=1; f() { :; }; alias q=w; shopt -s nullglob; set -f; sleep 5'",
];

const AFTER: &str = r#"
command echo command; builtin echo builtin; (exec echo exec)
bash -c 'echo child $0' name
f() { local v=1; echo "$FUNCNAME $v $#"; return 3; }; f a b; echo "$?"
echo "$x $- $SHLVL $BASH_SUBSHELL ${#FUNCNAME[@]} $PWD" /et[c] ${y:-~}
for i in 1 2; do [ $i = 1 ] && continue; break; done; echo "$i"
[[ abc == a* ]] && echo match; echo $((1 + 1)); cat <<< "$(echo here)"
echo a | sed s/a/b/ | cat
type q f
history
read -r line
echo DATA
echo "$line"
set -u
echo "$nope"
echo "goes on"
"#;

/// What `AFTER` prints in a shell that reads its script from stdin.
async fn after(command: &str) -> (String, i32) {
    let script = format!("bash <<'SCRIPT'\nhistory -s kept\n{command}{AFTER}SCRIPT\n");
    let result = Bash::new().exec(&script).await.unwrap();
    (result.stdout.to_string(), result.exit_code)
}

#[tokio::test(start_paused = true)]
async fn timeout_leaves_nothing_behind() {
    let expected = after(":").await;
    assert!(expected.0.contains("\necho DATA\n"), "{}", expected.0);
    assert!(!expected.0.contains("goes on"), "{}", expected.0);
    let mut wrong = Vec::new();
    for command in CUT_OFF {
        let rounds = format!(
            "for n in {{1..20}}; do timeout 0.05 {command}\n[ $? = 124 ] || exit 99; done > /dev/null"
        );
        let got = after(&rounds).await;
        if got != expected {
            let line = got.0.lines().find(|line| !expected.0.contains(line));
            wrong.push(format!("{command}: {line:?}, status {}", got.1));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The caller's deadline cuts off, too, and the session goes on after it.
#[tokio::test(start_paused = true)]
async fn a_deadline_leaves_no_depth_behind() {
    for command in [
        "command sleep 5",
        "bash -c 'sleep 5'",
        "bash -ic 'sleep 5'",
        "bash <<< 'sleep 5'",
        "bash -c 'f() { sleep 5; }; f'",
    ] {
        let mut bash = Bash::new();
        bash.exec("history -s kept").await.unwrap();
        for _ in 0..20 {
            let options = ExecOptions::new().timeout(Duration::from_millis(50));
            assert!(bash.exec_with_options(command, options).await.is_err());
        }
        let script =
            "command echo command; bash -c 'echo child'; history | grep -cx ' *[0-9]*  kept'
set -u
echo \"$nope\"
echo 'goes on'";
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.stdout, "command\nchild\n1\n", "{command}");
    }
}
