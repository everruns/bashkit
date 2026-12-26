//! L-ARITH-001: text that reaches a builtin through an expanded argument is
//! data. A command in it must not run when the builtin expands the text again
//! as an associative array key (`unset "$t"`) or as a list
//! (`declare -a "x=$v"`). bash runs it.

use bashkit::Bash;

const SETUP: &str = "x='$(echo ran >&2)'; set -- \"$x\"; q=; n=x; w=abc; i=(5 6)
declare -A c=([a]=1) d=([a]=a) e";

/// Keys whose command ran here before the fix.
const REFUSED: &[&str] = &[
    "$(echo ran >&2)",
    "a$(echo ran >&2)",
    "\"$(echo ran >&2)\"",
    "${x@P}",
    "${1@P}",
    "${!n@P}",
    "${q:-$(echo ran >&2)}",
    "${q:=$(echo ran >&2)}",
    "$((1 + $(echo ran >&2)))",
    "$(<$(echo ran >&2))",
];

/// Keys that run a command in bash but never did here.
const PLAIN: &[&str] = &[
    QUOTED,
    "`echo ran >&2`",
    "${w/a/$(echo ran >&2)}",
    "${w:$(echo ran >&2)}",
    "${d[$(echo ran >&2)]}",
    "<(echo ran >&2)",
    ">(echo ran >&2)",
];

/// Closes and reopens the quotes of a caller that writes `c['$k']`.
const QUOTED: &str = "'$(echo ran >&2)'";

async fn run(key: &str, sink: &str) -> (String, bashkit::ExecResult) {
    let key = key.replace('\'', "'\\''");
    let script = format!("{SETUP}\nk='{key}'; t=\"c[$k]\"; ti=\"i[$k]\"\n{sink}\necho \"rc=$?\"");
    let result = Bash::new().exec(&script).await.expect("exec");
    (script, result)
}

#[tokio::test]
async fn command_in_an_expanded_argument_is_refused() {
    for sink in [
        "unset \"c['$k']\"",
        "declare \"c['$k']=1\"",
        "declare -a \"y=('$k')\"",
        "declare -A \"e=(['$k']=1)\"",
    ] {
        let (script, result) = run(QUOTED, sink).await;
        assert!(!result.stderr.contains("ran\n"), "{script}");
        assert!(result.stderr.contains("is not run"), "{script}");
    }
    for key in REFUSED {
        for sink in [
            "unset \"$t\"",
            "unset -v \"$t\"",
            "unset \"c[$k]\"",
            "command unset \"$t\"",
            "declare -n r=c; unset \"r[$k]\"",
            "declare \"$t=1\"",
            "declare \"$t+=1\"",
            "declare \"c[$k]=1\"",
            "typeset \"$t=1\"",
            "f() { local -A c; local \"$t=1\"; }; f \"$@\"",
            "f() { declare -g \"$t=1\"; }; f \"$@\"",
            "declare -n r=\"$t\"; declare r=1",
            "declare -A \"e=([$k]=1)\"",
            "v=\"([$k]=1)\"; declare -A e=\"$v\"",
        ] {
            let (script, result) = run(key, sink).await;
            assert!(!result.stderr.contains("ran\n"), "{script}: {result:?}");
            assert!(
                result.stderr.contains("is not run") && result.stdout.contains("rc=1"),
                "{script}: {result:?}"
            );
        }
    }
}

/// Sinks with another error, or none. They must not run it either.
#[tokio::test]
async fn command_in_an_expanded_name_never_runs() {
    for key in REFUSED.iter().chain(PLAIN) {
        for sink in [
            "unset \"$t\"",
            "unset \"$ti\"",
            "declare \"$t=1\"",
            "declare \"$ti=1\"",
            "declare -a \"y=($k)\"",
            "export \"$t=1\"",
            "readonly \"$t=1\"",
            "read \"$t\" <<< 1",
            "printf -v \"$t\" 1",
            "mapfile \"$t\" <<< 1",
            "getopts a \"$t\" -a",
            "wait -n -p \"$t\"",
            "test -v \"$t\"",
            "[[ -v $t ]]",
            "[[ $t -eq 1 ]]",
            "let \"$t=1\"",
            "(( $t ))",
            "echo $((t)) ${i[t]} ${i[$k]}",
            "echo \"${!t}\"",
            "declare -n r=\"$t\"; r=1",
            "declare -n r=\"$t\"; echo \"$r\" ${r:-d}",
        ] {
            let (script, result) = run(key, sink).await;
            assert!(!result.stderr.contains("ran\n"), "{script}: {result:?}");
        }
    }
}

/// Refused, not half done: nothing is removed or written, the other operands
/// are handled, and the shell goes on with working substitutions.
#[tokio::test]
async fn refusal_leaves_the_shell_usable() {
    let result = Bash::new()
        .exec(
            "declare -A c=([a]=1 [b]=2); k='$(echo a)'; y=1\n\
             unset \"c[$k]\" y \"c[b]\" || echo failed\n\
             declare \"c[$k]=3\" \"c[z]=4\"\n\
             declare \"c[\\${new:=v}]=5\"\n\
             echo \"${c[a]} ${#c[@]} ${c[z]} ${y-unset} ${new-unset} $(echo sub)\"",
        )
        .await
        .expect("exec");
    assert_eq!(result.stdout, "failed\n1 2 4 unset unset sub\n");
    assert_eq!(result.stderr.matches("is not run").count(), 3);

    // The echo of the argument is bounded (TM-DOS-130).
    let result = Bash::new()
        .exec("declare -A c; k=$(printf '%09999d' 0); unset \"c[$k\\$(x)]\"")
        .await
        .expect("exec");
    assert!(result.stderr.contains("is not run") && result.stderr.len() < 1024);
}

/// What a refused operand did before the command in it is undone.
#[tokio::test]
async fn refusal_undoes_what_the_operand_did() {
    for (refused, expected) in [
        (
            "unset \"m[$k]\"",
            "declare -A m=([a]=\"1\" )|declare -- l=\"1\"",
        ),
        (
            "declare \"m[$k]=2\"",
            "declare -A m=([a]=\"1\" )|declare -- l=\"1\"",
        ),
        // The scalar does not become an array, and no attribute is set.
        (
            "declare -aix \"l=($k)\"",
            "declare -A m=([a]=\"1\" )|declare -- l=\"1\"",
        ),
        (
            "declare -A \"m=([b]=2 [c]=$k)\"",
            "declare -A m=([a]=\"1\" )|declare -- l=\"1\"",
        ),
        // `+=` stores each element before the next one expands.
        (
            "declare -A \"m+=([a]=2 [b]=2 [c]=$k)\"",
            "declare -A m=([a]=\"1\" )|declare -- l=\"1\"",
        ),
        (
            "declare -a \"m[$k]=2\" \"l[1]=2\"",
            "declare -A m=([a]=\"1\" )|declare -a l=([0]=\"1\" [1]=\"2\")",
        ),
    ] {
        let result = Bash::new()
            .exec(&format!(
                "y=1; l=1; declare -A m=([a]=1); k='$((y=7))$(echo ran >&2)'\n{refused}\n\
                 echo \"rc=$? y=$y\"; declare -p m l"
            ))
            .await
            .expect("exec");
        let (m, l) = expected.split_once('|').expect("two lines");
        assert_eq!(
            result.stdout,
            format!("rc=1 y=1\n{m}\n{l}\n"),
            "{refused}: {result:?}"
        );
    }

    // Nor does an empty local hide the caller's variable.
    for refused in [
        "local \"m[$k]=2\"",
        "declare \"m[$k]=2\"",
        "local -A \"m=([b]=$k)\"",
        "declare -a \"l=($k)\"",
        "local -a \"l=($k)\"",
        "local \"l[$k]=2\"",
    ] {
        let result = Bash::new()
            .exec(&format!(
                "l=1; declare -A m=([a]=1); k='$(echo ran >&2)'\n\
                 f() {{ {refused}; echo \"rc=$? ${{m[a]}} $l\"; m[b]=2; }}\n\
                 f; declare -p m l"
            ))
            .await
            .expect("exec");
        assert_eq!(
            result.stdout, "rc=1 1 1\ndeclare -A m=([b]=\"2\" [a]=\"1\" )\ndeclare -- l=\"1\"\n",
            "{refused}: {result:?}"
        );
    }

    // `l=5 f` is still the binding that `unset` removes.
    let result = Bash::new()
        .exec(
            "k='$(echo ran >&2)'; l=2\n\
             f() { local \"l[$k]=1\"; echo $l; unset l; echo $l; }; l=5 f; echo $l",
        )
        .await
        .expect("exec");
    assert_eq!(result.stdout, "5\n2\n2\n");

    // Arithmetic alone is not refused and may assign, as in bash.
    let result = Bash::new()
        .exec("y=1; declare -A m; k='$((y=7))'; unset \"m[$k]\"; echo \"$? $y\"")
        .await
        .expect("exec");
    assert_eq!(result.stdout, "0 7\n");
}

/// The script's own text is no expanded argument.
#[tokio::test]
async fn substitutions_in_source_text_still_run() {
    let result = Bash::new()
        .exec(
            "declare -A c; c[$(echo a)]=1; c+=([$(echo b)]=2); declare -a y=($(echo 1 2))\n\
             k=$(echo a); unset \"c[$(echo b)]\"; echo \"${!c[@]} ${y[@]}\"; unset 'c[$k]'; echo ${#c[@]}",
        )
        .await
        .expect("exec");
    assert_eq!(result.stdout, "a 1 2\n0\n");
    assert_eq!(result.stderr, "");
}
