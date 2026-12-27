//! One expansion inside another (#3221). The matrices `nested-expansion` and
//! `nested-expansion-deep` compare the values with bash; these tests cover
//! what a comparison cannot: limits, how often a command runs, and data that
//! must stay data.

use bashkit::{Bash, ExecResult};

async fn run(script: &str) -> ExecResult {
    Bash::new().exec(script).await.unwrap()
}

/// The places of the issue, with the word counter it starts from.
#[tokio::test]
async fn word_counters_count() {
    let words = "declare -A n; for w in The the THE; do";
    for body in [
        "n[${w,,}]=$(( ${n[${w,,}]:-0} + 1 ))",
        "(( n[${w,,}]++ ))",
        "(( n[${w,,}] += 1 ))",
        "let 'n[${w,,}]++'",
        "n[${w,,}]=$(( n[${w,,}] + 1 ))",
        "for (( i = 0; i < 1; i++, n[${w,,}]++ )); do :; done",
        "n[${w,,}]=$(( ${n[\"${w,,}\"]:-0} + ${#n[@]} * 0 + 1 ))",
    ] {
        let result = run(&format!("{words} {body}; done; echo \"${{n[the]}}\"")).await;
        assert_eq!(result.stdout, "3\n", "{body}: {}", result.stderr);
    }
}

/// Every place runs a command it holds once, and only when it is used.
#[tokio::test]
async fn a_nested_command_runs_once() {
    let hit = "$(echo >> /log; echo 1)";
    for (place, runs) in [
        ("${q:-HIT}", 1),
        ("${q:-${q:-HIT}}", 1),
        ("${q:-\"HIT\"}", 1),
        ("${q:=${q:-HIT}}", 1),
        ("${v:-HIT}", 0),
        ("${v:-${q:-HIT}}", 0),
        ("${q:+${q:-HIT}}", 0),
        ("${v/a/HIT}", 1),
        ("${v/HIT/a}", 1),
        ("${v#HIT}", 1),
        ("${v^^HIT}", 1),
        ("${a[@]/a/HIT}", 1),
        ("${a[@]#${q:-HIT}}", 1),
        ("${a[HIT]}", 1),
        ("${#a[HIT]}", 1),
        ("${a[HIT]:-d}", 1),
        ("${v:HIT:HIT}", 2),
        ("${c[HIT]}", 1),
        ("${#c[HIT]}", 1),
        ("$(( c[HIT] ))", 1),
        ("$(( ${c[HIT]:-0} + a[HIT] ))", 2),
        ("$(( ${q:-$(( HIT ))} ))", 1),
    ] {
        for word in [
            place.to_string(),
            format!("\"{place}\""),
            format!("x{place}\"y\""),
        ] {
            let word = word.replace("HIT", hit);
            let script = format!(
                "v=abc; a=(aa ab 3); declare -A c=([1]=5); : > /log\n: {word}\nwc -l < /log"
            );
            let result = run(&script).await;
            assert_eq!(
                result.stdout.trim(),
                runs.to_string(),
                "{word}: {}",
                result.stderr
            );
        }
    }
}

/// L-ARITH-001: a value that looks like shell code is a value, however deep
/// the expansion that gives it.
#[tokio::test]
async fn values_are_never_expanded_again() {
    let setup = "k='$(echo >> /log)'; t='`echo >> /log`'; p='${q:=set}'; e='a[$(echo >> /log)]'\n\
                 a=(1 2); declare -A c; v=abc; : > /log\n";
    for value in ["$k", "$t", "$p", "$e"] {
        for place in [
            "echo \"${u:-${u:-V}}\"",
            "echo ${u:-\"${u:-V}\"}",
            "echo \"${v/b/${u:-V}}\" \"${v#${u:-V}}\"",
            "c[V]=1; echo \"${c[V]}\" \"${#c[V]}\"; (( c[V]++ )); echo $(( c[V] + ${c[V]:-0} ))",
            "echo \"${c[${u:-V}]:-none}\"",
            "x=${u:-${u:-V}}; echo \"$x\"",
            "echo $(( ${u:-V} ))",
            "echo $(( a[${u:-V}] ))",
            "echo \"${a[${u:-V}]}\" \"${v:${u:-V}}\"",
        ] {
            let script = place.replace('V', value);
            let result = run(&format!(
                "{setup}{script}\necho; wc -l < /log; echo \"[$q]\""
            ))
            .await;
            // An arithmetic error ends its own line only.
            assert!(
                result.stdout.ends_with("\n0\n[]\n"),
                "{script}: {:?} {:?}", // debug-ok: assert-failure message
                result.stdout,
                result.stderr
            );
        }
    }
}

/// `let` expands a key in its argument, and refuses to run anything there.
#[tokio::test]
async fn let_runs_nothing_in_its_argument() {
    let setup = "x='$(echo >> /log)'; declare -A c; : > /log; ";
    for arg in [
        "c[${x@P}]=1",
        "c[${q:=1}]=1",
        "c[${q:-${x@P}}]=1",
        "c[${q:-$x}]=1",
    ] {
        let result = run(&format!("{setup}let '{arg}'; wc -l < /log; echo \"[$q]\"")).await;
        assert_eq!(result.stdout, "0\n[]\n", "{arg}: {}", result.stderr);
    }
}

/// A key that looks like syntax names the same element everywhere.
#[tokio::test]
async fn special_keys_round_trip_through_arithmetic() {
    for key in [
        "]", "[", "}", "a b", "'", "\\\"", "\\\\", "\\$x", "@", "*", "a]b[c", "é]",
    ] {
        let script = format!(
            "declare -A c; k=\"{key}\"; (( c[$k] = 4 )); (( c[$k]++ ))\n\
             echo \"$(( c[$k] )) $(( ${{c[$k]}} )) ${{c[$k]}} ${{#c[$k]}} ${{q:-${{c[$k]}}}}\"\n\
             [ \"${{!c[*]}}\" = \"$k\" ] && echo same"
        );
        let result = run(&script).await;
        assert_eq!(
            result.stdout, "5 5 5 1 5\nsame\n",
            "{key}: {}",
            result.stderr
        );
    }
}

/// THREAT[TM-DOS-022]: nesting past the cap is an error, not an overflow, and
/// the shell goes on.
#[tokio::test]
async fn nesting_is_capped_in_every_place() {
    for (open, close) in [
        ("${q:-", "}"),
        ("${q:-\"", "\"}"),
        ("${c[", "]}"),
        ("${v/x/", "}"),
        ("${v:", "}"),
        ("$(( ", " ))"),
        ("$(( ${q:-", "} ))"),
    ] {
        for depth in [8, 40, 400] {
            let word = format!("{}1{}", open.repeat(depth), close.repeat(depth));
            let script = format!("declare -A c; v=abc\neval ': {word}'\necho next");
            let mut bash = Bash::new();
            let result = bash.exec(&script).await;
            if depth == 8 {
                let result = result.unwrap();
                assert_eq!(result.stdout, "next\n", "{open} {depth}: {}", result.stderr);
                assert!(
                    !result.stderr.contains("exceeded"),
                    "{open}: {}",
                    result.stderr
                );
            }
            let after = bash.exec("echo after").await.unwrap();
            assert_eq!(after.stdout, "after\n", "{open} {depth}");
        }
    }
}
