//! A limit is loud: a script that meets one either finishes with the result it
//! would have had without the limit, or fails saying so. It never goes on with
//! part of its data (#3201).
//!
//! Decision: every construct runs under every limit, at several values, and is
//! compared with the same script run without the limit. A new construct or limit
//! is one more row; nobody has to guess which pair truncates.

use bashkit::{Bash, ExecutionLimits, MemoryLimits};

/// Each prints how much data it ended up with.
const CONSTRUCTS: &[&str] = &[
    "a=($(seq 1 60)); echo ${#a[@]}",
    "a=(); a+=($(seq 1 60)); echo ${#a[@]}",
    "a=(); for i in {1..60}; do a+=(\"$i\"); done; echo ${#a[@]}",
    "a=(x{1..60}); echo ${#a[@]}",
    "a=({1..30} \"${a[@]}\" {1..30}); echo ${#a[@]}",
    "a=(); for i in {1..60}; do a[i]=x; done; echo ${#a[@]}",
    "for i in {1..60}; do ((a[i]=i)); done; echo ${#a[@]}",
    "for i in {1..60}; do printf -v \"a[$i]\" x; done; echo ${#a[@]}",
    "for i in {1..60}; do : ${a[i]:=x}; done; echo ${#a[@]}",
    "a=($(for i in {1..60}; do echo \"[$i]=$i\"; done)); echo ${#a[@]}",
    "a=([3]=x [70]=y {1..60}); echo ${#a[@]}",
    "declare -a a=({1..60}); echo ${#a[@]}",
    "declare -a a; a+=({1..60}); echo ${#a[@]}",
    "f() { local a=({1..60}); echo ${#a[@]}; }; f",
    "f() { local -a a; a=({1..60}); a+=(y); echo ${#a[@]}; }; f",
    "f() { local -n r=$1; r=({1..60}); r+=(z); }; f a; echo ${#a[@]}",
    "readonly a=({1..60}); echo ${#a[@]}",
    "declare -A m=($(seq 1 120)); echo ${#m[@]}",
    "declare -A m; m=($(seq 1 120)); echo ${#m[@]}",
    "declare -A m; for i in {1..60}; do m[$i]=x; done; echo ${#m[@]}",
    "declare -A m; for i in {1..60}; do m+=([$i]=x); done; echo ${#m[@]}",
    "mapfile -t a < <(seq 1 60); echo ${#a[@]}",
    "readarray -t a <<< \"$(seq 1 60)\"; echo ${#a[@]}",
    "read -ra a <<< \"$(echo {1..60})\"; echo ${#a[@]}",
    "IFS=, read -ra a <<< \"$(seq -s, 1 60)\"; echo ${#a[@]}",
    "a=({1..30}); b=(\"${a[@]}\" \"${a[@]}\"); echo ${#b[@]}",
    "a=({1..30}); b=(\"${a[@]}\"); c=(\"${b[@]/#/x}\"); echo ${#c[@]}",
    "set -- $(seq 1 60); echo $#",
    "set -- $(seq 1 60); a=(\"$@\"); echo $# ${#a[@]}",
    "s=$(seq 1 60); set -- $s; echo $#",
    "s=$(seq 1 60); n=0; for w in $s; do n=$((n+1)); done; echo $n",
    "s=$(seq 1 60); f() { echo $#; }; f $s; f $s$s",
    "s=$(seq 1 60); f() { echo $#; }; f \"a$s\" $s\"b\"$s",
    "s=$(seq 1 60); a=($s); echo ${#a[@]}",
    "s=$(seq 1 60); select_all() { echo \"$*\"; }; select_all $s | wc -w",
    "s=; for i in {1..60}; do s+=0123456789; done; echo ${#s}",
    "s=$(printf 'x%.0s' {1..900}); t=${s//x/yyyy}; echo ${#t}",
    "s=$(printf 'x%.0s' {1..900}); t=\"$s$s$s$s\"; echo ${#t}",
    "s=$(printf 'x%.0s' {1..900}); printf -v t '%s%s%s' \"$s\" \"$s\" \"$s\"; echo ${#t}",
    "read -r s <<< \"$(printf 'x%.0s' {1..3000})\"; echo ${#s}",
    "export S=$(printf 'x%.0s' {1..3000}); echo ${#S}",
    "for i in {1..60}; do declare \"v$i=$i\"; done; echo ${!v*} | wc -w",
    "for i in {1..60}; do eval \"v$i=$i\"; done; echo \"$v1 $v30 $v60\"",
    "for i in {1..60}; do export \"v$i=$i\"; done; env | grep -c '^v'",
    "for i in {1..60}; do eval \"f$i() { echo $i; }\"; done; f1; f30; f60",
    "for i in {1..60}; do : > \"g$i\"; done; echo g* | wc -w; a=(g*); echo ${#a[@]}",
    "{ for i in {1..3000}; do echo line$i; done; } | wc -l",
    "x=$(for i in {1..3000}; do echo line$i; done); echo ${#x}",
    "cat <(seq 1 3000) <(seq 1 3000) | wc -l",
    "cat <<< \"$(seq 1 3000)\" | wc -l",
    "seq 1 3000 > big; while read -r l; do echo \"$l$l\"; done < big | wc -c",
    "coproc C { seq 1 3000; }; wc -l <&\"${C[0]}\"; wait",
    "seq 1 3000 & wait",
    "echo {1..3000} | wc -w",
    "echo {a,b,c}{1..30}{x,y} | wc -w",
];

fn plain() -> Bash {
    Bash::builder().build()
}

fn with_memory(limits: MemoryLimits) -> Bash {
    Bash::builder().memory_limits(limits).build()
}

fn with_execution(limits: ExecutionLimits) -> Bash {
    Bash::builder().limits(limits).build()
}

async fn sweep(limit: &str, values: &[usize], shell: impl Fn(usize) -> Bash) {
    let mut silent = Vec::new();
    let mut refused = 0;
    for script in CONSTRUCTS {
        let free = plain().exec(script).await.unwrap();
        for &value in values {
            match shell(value).exec(script).await {
                Err(_) => refused += 1,
                // `echo` after the refusal may still run where the limit is an
                // ordinary command failure, as long as something says so.
                Ok(r) if r.stderr.contains("limit") || r.stderr.contains("too many") => {
                    refused += 1;
                }
                Ok(r) if r.stdout == free.stdout && r.exit_code == free.exit_code => {}
                Ok(r) => silent.push(format!(
                    "{limit}={value}: {script}\n   got {:?} (exit {}, stderr {:?}), without the limit {:?}",
                    r.stdout.chars().take(80).collect::<String>(),
                    r.exit_code,
                    r.stderr,
                    free.stdout.chars().take(80).collect::<String>(),
                )),
            }
        }
    }
    assert!(refused > 0, "{limit}: no construct reached the limit");
    assert!(
        silent.is_empty(),
        "{} runs went on with part of their data:\n{}",
        silent.len(),
        silent.join("\n")
    );
}

#[tokio::test]
async fn array_entry_limit_is_loud_everywhere() {
    sweep("max_array_entries", &[1, 29, 30, 59, 60, 61], |n| {
        with_memory(MemoryLimits::new().max_array_entries(n))
    })
    .await;
}

#[tokio::test]
async fn variable_limits_are_loud_everywhere() {
    sweep("max_total_variable_bytes", &[60, 599, 2000, 9000], |n| {
        with_memory(MemoryLimits::new().max_total_variable_bytes(n))
    })
    .await;
    sweep("max_variable_count", &[1, 20, 59], |n| {
        with_memory(MemoryLimits::new().max_variable_count(n))
    })
    .await;
}

#[tokio::test]
async fn function_limit_is_loud_everywhere() {
    sweep("max_function_count", &[0, 1, 59], |n| {
        with_memory(MemoryLimits::new().max_function_count(n))
    })
    .await;
}

#[tokio::test]
async fn word_split_limit_is_loud_everywhere() {
    sweep("max_word_split_fields", &[1, 30, 59, 61], |n| {
        with_execution(ExecutionLimits::new().max_word_split_fields(n))
    })
    .await;
}

#[tokio::test]
async fn live_byte_limit_is_loud_everywhere() {
    sweep(
        "max_live_intermediate_bytes",
        &[2_000, 8_000, 20_000, 60_000],
        |n| with_execution(ExecutionLimits::new().max_live_intermediate_bytes(n as u64)),
    )
    .await;
}

/// Limits a host cannot lower: the script has to be large enough to meet them.
#[tokio::test]
async fn fixed_expansion_limits_are_loud() {
    for script in [
        "echo {1..100001} | wc -w",
        "echo {a,b}{1..50001} | wc -w",
        "for i in {1..60000}{a,b}; do :; done; echo $i",
        "a=({1..100001}); echo ${#a[@]}",
    ] {
        match plain().exec(script).await {
            Err(e) => assert!(
                e.to_string().contains("brace"),
                "{script}: the error should name the limit: {e}"
            ),
            Ok(r) => panic!("{script}: went on with {:?} {:?}", r.stdout, r.stderr),
        }
    }
    let ok = plain().exec("echo {1..20000} | wc -w").await.unwrap();
    assert_eq!(ok.stdout.trim(), "20000");
}

/// Matching a long value is a yes or a no, never a "no" that means "gave up":
/// an extended pattern used to stop matching after about 24 characters.
#[tokio::test]
async fn patterns_answer_the_same_at_any_length() {
    let script = r#"
        shopt -s extglob
        for n in 1 8 16 17 24 25 49 50 64 65 200 5000; do
            s=$(printf '7%.0s' $(seq 1 $n))
            r=
            [[ $s == +([0-9]) ]] && r+=a
            [[ $s == *([0-9]) ]] && r+=b
            [[ $s != +([a-z]) ]] && r+=c
            [[ "${s}x" != +([0-9]) ]] && r+=d
            [[ "${s}x" == !(*y) ]] && r+=e
            [[ "${s}x" == @(+([0-9])x|z) ]] && r+=f
            [[ $s == *7* ]] && r+=g
            case $s in +([0-9])) r+=h ;; esac
            [[ -z ${s##+([0-9])} ]] && r+=i
            [[ -z ${s%%+([0-9])} ]] && r+=j
            [[ ${s//+([0-9])/X} == X ]] && r+=k
            t=${s#+([0-9])}; [[ ${#t} == $((n - 1)) ]] && r+=l
            t=${s%+([0-9])}; [[ ${#t} == $((n - 1)) ]] && r+=m
            [[ $r == abcdefghijklm ]] || echo "$n: $r"
        done
        echo done
    "#;
    let result = plain().exec(script).await.unwrap();
    assert_eq!(result.stdout, "done\n", "{}", result.stderr);
}

/// Output is held once on its way through a construct, so each one carries
/// nearly the whole live-byte limit, not half or a third of it (#3203).
#[tokio::test]
async fn every_construct_carries_the_whole_live_byte_limit() {
    const LIMIT: u64 = 4_000_000;
    const MIB: usize = 1_000_000;
    // `DATA` writes the data. The second list feeds the captured text to one more
    // command, which owns a real second copy.
    let once = [
        "DATA | wc -c",
        "{ DATA; } | wc -c",
        "{ echo x; DATA; } | wc -c",
        "{ { DATA; }; echo x; } | wc -c",
        "p() { DATA; }; p | wc -c",
        "p() { DATA; echo x; }; p > out; wc -c < out",
        "for i in 1; do DATA; done | wc -c",
        "for i in 1 2 3 4 5 6 7 8 9 10 11 12; do cat tenth; done | wc -c",
        "while DATA; do break; done | wc -c",
        "if true; then DATA; fi | wc -c",
        "case x in x) DATA ;; esac | wc -c",
        "( DATA ) | wc -c",
        "( echo x; DATA ) | wc -c",
        "eval 'DATA' | wc -c",
        "true && DATA | wc -c",
        "{ DATA; true; } 2>&1 | wc -c",
        "{ DATA >&2; true; } 2>&1 | wc -c",
        "wc -c < <(DATA)",
        "wc -c < <(for i in 1; do DATA; done)",
        "wc -c <<< \"$(DATA)\"",
        "echo \"$(DATA)\" | wc -c",
        "echo \"$({ DATA; })\" | wc -c",
        "[ -n \"$(DATA)\" ]",
        "coproc { DATA; }; wc -c <&\"${COPROC[0]}\"; wait",
        "{ DATA; } > out & wait",
        "f() { trap : RETURN; DATA; }; f | wc -c",
    ];
    let twice = [
        "echo \"$(echo \"$(DATA)\")\" | wc -c",
        "cat <<< \"$(DATA)\" | wc -c",
        "grep -c x <(DATA)",
    ];
    let mut failed = Vec::new();
    for (scripts, share) in [(&once[..], 90), (&twice[..], 45)] {
        for script in scripts {
            let size = LIMIT as usize / 100 * share;
            let mut bash =
                with_execution(ExecutionLimits::new().max_live_intermediate_bytes(LIMIT));
            let line = [vec![b'x'; 99], vec![b'\n']].concat();
            let data = line.repeat(size / 100);
            // Several files, so that no single read is the largest item.
            let mut command = String::from("cat");
            for (i, part) in data.chunks(MIB / 2).enumerate() {
                let name = format!("/part{i}");
                bash.fs()
                    .write_file(std::path::Path::new(&name), part)
                    .await
                    .unwrap();
                command.push_str(&format!(" {name}"));
            }
            bash.fs()
                .write_file(std::path::Path::new("/tenth"), &data[..size / 12])
                .await
                .unwrap();
            let script = format!("cd /; {}", script.replace("DATA", &command));
            match bash.exec(&script).await {
                Ok(r) if r.exit_code == 0 => {}
                Ok(r) => failed.push(format!("{script}: exit {} {}", r.exit_code, r.stderr)),
                Err(e) => failed.push(format!("{script}: {e}")),
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
