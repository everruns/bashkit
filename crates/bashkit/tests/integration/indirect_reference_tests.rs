//! Finite, ordinary indirect-reference compatibility fixtures.

use bashkit::Bash;
use std::process::Command;

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn indirect_reference_nested_index_matches_bash() {
    let script = r#"a=(zero one); b=(1); r='a[b[0]]'; printf '%s/%s\n' "${!r}" "${a[b[0]]}""#;
    let result = Bash::new().exec(script).await.unwrap();
    let oracle = Command::new("bash")
        .env_clear()
        .args(["--noprofile", "--norc", "-c", script])
        .output()
        .unwrap();
    assert_eq!(result.stdout, "one/one\n");
    assert_eq!(result.stderr, "");
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.as_bytes(), oracle.stdout);
    assert_eq!(result.stderr.as_bytes(), oracle.stderr);
    assert_eq!(Some(result.exit_code), oracle.status.code());
}

#[tokio::test]
async fn indirect_reference_quoted_and_escaped_bracket_keys() {
    let script = r#"
declare -A items
items['left]right']=ok
quoted='items["left]right"]'
escaped='items[left\]right]'
printf '%s/%s/%s\n' "${!quoted}" "${!escaped}" "${items['left]right']}"
"#;
    let result = Bash::new().exec(script).await.unwrap();
    assert_eq!(result.stdout, "ok/ok/ok\n");
    assert_eq!(result.stderr, "");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn indirect_reference_explicit_default_and_slice_remain_valid() {
    let script = r#"a=(zero one); r='a[1]'; printf '%s/%s\n' "${!r:-fallback}" "${!r:1}""#;
    let result = Bash::new().exec(script).await.unwrap();
    let oracle = Command::new("bash")
        .env_clear()
        .args(["--noprofile", "--norc", "-c", script])
        .output()
        .unwrap();
    assert_eq!(result.stdout, "one/ne\n");
    assert_eq!(result.stderr, "");
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.as_bytes(), oracle.stdout);
    assert_eq!(result.stderr.as_bytes(), oracle.stderr);
    assert_eq!(Some(result.exit_code), oracle.status.code());
}

#[tokio::test]
async fn indirect_reference_trailing_text_is_rejected_and_session_recovers() {
    let mut bash = Bash::new();
    let result = bash
        .exec(r#"r='items[0][1]'; printf '%s' "${!r}""#)
        .await
        .unwrap();
    assert_eq!(result.stdout, "");
    assert!(result.stderr.contains("invalid variable name"));
    assert_eq!(result.exit_code, 1);
    let recovered = bash.exec("printf ok").await.unwrap();
    assert_eq!(recovered.stdout, "ok");
    assert_eq!(recovered.stderr, "");
    assert_eq!(recovered.exit_code, 0);
}

/// L-ARITH-001: an indirect target is data, so `@P` in its key runs nothing.
/// As in bash, all but the first are a bad substitution.
#[tokio::test]
async fn indirect_reference_prompt_operator_in_key_never_runs() {
    for key in [
        "${x@P}",
        "${x@P }",
        "${x@PP}",
        "${x@P:-b}",
        "${x@P#z}",
        "${x@P[0]}",
        "${x@P$y}",
        "${x@P\"\"}",
        "${x[0]@P}",
        "${x[0]@P }",
        "${1@P}",
        "${@@P:1}",
        "${!n@P}",
        "${!n@PP}",
        "${c[a]@P:-b}",
        "${y:-${x@P }}",
        "\"${x@P }\"",
        "$((${x@P }))",
    ] {
        for form in ["${!r}", "${!r:-d}", "${!r#a}", "${!r:1}", "${!a[0]}"] {
            let script = format!(
                "set -- '$(echo ran >&2)'; x=$1; n=x; declare -A c=([a]=$1)\n\
                 r='c[{key}]'; a=(\"$r\")\necho \"{form}\""
            );
            let result = Bash::new().exec(&script).await.unwrap();
            assert!(
                result.stderr.contains("invalid variable name")
                    || result.stderr.contains("bad substitution"),
                "{script}: {}",
                result.stderr
            );
            assert!(!result.stderr.contains("ran\n"), "{script}");
            assert_eq!(result.exit_code, 1, "{script}");
        }
    }
}

/// L-ARITH-001: nor does it assign. It could write `PS4`, which `set -x` runs.
#[tokio::test]
async fn indirect_reference_never_assigns() {
    for key in [
        "${new=$x}",
        "${new:=$x}",
        "${n=$x}",
        "${!n:=$x}",
        "${a[7]:=$x}",
        "${w#${new:=$x}}",
        "${w/a/${new=$x}}",
        "${u:-${new:=$x}}",
        "\"${new=$x}\"",
        "${ echo ran >&2; }",
    ] {
        for form in [
            "${!r}", "${!r:-d}", "${!r:=d}", "${!r#a}", "${!r:1}", "${!a[0]}", "${!r@Q}",
            "${!r@P}", "${!r@A}",
        ] {
            for array in ["a", "c"] {
                let script = format!(
                    "x='$(echo ran >&2)'; w=abc; declare -A c; declare -n n=new; r='{array}[{key}]'; a=(\"$r\")\n\
                     echo \"{form}\"\necho \"new=${{new-unset}} a=${{#a[@]}}\""
                );
                let result = Bash::new().exec(&script).await.unwrap();
                assert_eq!(result.stdout, "new=unset a=1\n", "{script}");
                // An error, not the command in the data.
                assert!(!result.stderr.is_empty(), "{script}");
                assert!(!result.stderr.lines().any(|l| l == "ran"), "{script}");
            }
        }
    }
    // `$\{new=$x}` is text, an element's key in a map and an error in an array.
    let script = r#"x='$(echo ran >&2)'; declare -A c; declare -n n=new
r='c[$\{new=$x}]'; echo "${!r}"
c['${new=$(echo ran >&2)}']=found; echo "${!r}"
r='a[$\{new=$x}]'; echo "${!r}"
echo "new=${new-unset}""#;
    let result = Bash::new().exec(script).await.unwrap();
    assert_eq!(result.stdout, "\nfound\nnew=unset\n");
    assert!(!result.stderr.is_empty());
    assert!(!result.stderr.lines().any(|l| l == "ran"));
    // A key that assigns nothing is read as in bash.
    for (key, value) in [
        ("a[${i:-1}]", "one"),
        ("a[$((n + 1))]", "one"),
        ("a[${b[0]}==5]", "one"),
        ("m[${i:-k=v}]", "map"),
        ("m['$(x)']", "text"),
    ] {
        let script = format!(
            "a=(zero one); b=(5); declare -A m=([k=v]=map ['$(x)']=text)\n\
             r=\"{}\"; echo \"${{!r}}\"",
            key.replace('$', "\\$")
        );
        let result = Bash::new().exec(&script).await.unwrap();
        assert_eq!(
            result.stdout,
            format!("{value}\n"),
            "{script}: {}",
            result.stderr
        );
    }
}

/// `@P` without a `$` before it is a plain key.
#[tokio::test]
async fn indirect_reference_key_with_at_sign_is_plain_text() {
    let script = "declare -A c=([me@Paris]=ok); r='c[me@Paris]'; echo \"${!r}\"";
    let result = Bash::new().exec(script).await.unwrap();
    assert_eq!(result.stdout, "ok\n");
    assert_eq!(result.exit_code, 0);
}
