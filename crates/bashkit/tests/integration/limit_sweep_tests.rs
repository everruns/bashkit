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
    "for i in 1 2 3; do { a=({1..30}); sleep 0.01; echo ${#a[@]}; } & done; wait",
    "for i in 1 2 3; do { f() { :; }; s=$(seq 1 300); sleep 0.01; echo ${#s}; } & done; wait",
    "{ a=({1..30}); echo ${#a[@]}; } | { a=({1..30}); cat; echo ${#a[@]}; }",
    "s=$(seq 1 300); (s+=$s; (s+=$s; (echo ${#s})); echo ${#s}); echo ${#s}",
    "for i in 1 2 3; do { eval \"$(for j in {1..30}; do echo 'x=1;'; done)\"; echo $x; } & done; wait",
    "for i in 1 2 3; do for w in $(seq 1 300); do sleep 0.01; echo $w; break; done & done; wait",
    "seq 1 3000 > big; sed -n '$p' big; sort -rn big > s; head -1 s",
    "for i in {1..300}; do echo 's/a/a/;'; done > p; echo a | sed -f p",
    "seq 1 300 | xargs echo | wc -w; seq 1 300 > l; mapfile -t a < l; echo ${#a[@]}",
    "echo {1..3000} | wc -w",
    "echo {a,b,c}{1..30}{x,y} | wc -w",
];

fn plain() -> Bash {
    Bash::builder().build()
}

fn with_memory(limits: MemoryLimits) -> Bash {
    Bash::builder().memory_limits(limits).build()
}

/// The time limit is not under test here, and ASan builds are slow.
fn with_execution(limits: ExecutionLimits) -> Bash {
    let timeout = std::time::Duration::from_secs(600);
    Bash::builder().limits(limits.timeout(timeout)).build()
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

/// The same for a filter at the end of a pipeline whose output is collected
/// (#3215): `cat` copied its input, and about twenty others left an output
/// buffer that was charged for its spare capacity too.
#[tokio::test]
async fn every_filter_carries_the_whole_live_byte_limit() {
    const LIMIT: usize = 1_000_000;
    let places = [
        "{ DATA | FILTER; } > /dev/null",
        "{ DATA | tr y z | FILTER; } > /dev/null",
        "{ DATA | cat | FILTER | cat; } > /dev/null",
        "( DATA | FILTER ) | wc -c",
        "p() { DATA; }; { p | FILTER; } > /dev/null",
        // A redirected file (#3257).
        "FILTER < /data > /dev/null",
        "{ FILTER; } < /data > /dev/null",
        "x() { FILTER < /data; }; x | wc -c",
        "x() { FILTER; }; x < /data > /dev/null",
        "exec 3< /data; FILTER <&3 > /dev/null",
        "exec < /data; FILTER > /dev/null",
    ];
    let filters = [
        "cat",
        "cat - /empty",
        "cat -n",
        "tee /dev/null",
        "tr x y",
        "tr -d q",
        "head -n 99999",
        "tail -n 99999",
        "sed s/x/y/",
        "grep x",
        "grep -v q",
        "awk 1",
        "cut -c1-200",
        "sort",
        "uniq",
        "rev",
        "tac",
        "fold -w 200",
        "expand",
        "unexpand",
        "nl",
        "paste -",
        "column",
        "fmt",
        "dd",
        "xargs -n 1 echo -n",
        "strings",
        "iconv -f utf8 -t utf8",
    ];
    // Lines of 100 bytes; `nl` and `cat -n` add 7 to each.
    let line = [vec![b'x'; 99], vec![b'\n']].concat();
    let data = line.repeat(LIMIT / 100 * 85 / 100);
    let mut failed = Vec::new();
    for filter in filters {
        for place in places {
            let mut bash = with_execution(
                ExecutionLimits::new()
                    .max_live_intermediate_bytes(LIMIT as u64)
                    .max_commands(100_000),
            );
            for (name, content) in [("/data", &data[..]), ("/empty", b"")] {
                bash.fs()
                    .write_file(std::path::Path::new(name), content)
                    .await
                    .unwrap();
            }
            let script = place.replace("DATA", "cat /data").replace("FILTER", filter);
            match bash.exec(&script).await {
                Ok(r) if r.exit_code == 0 => {}
                Ok(r) => failed.push(format!("{script}: exit {} {}", r.exit_code, r.stderr)),
                Err(e) => failed.push(format!("{script}: {e}")),
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// `sed` holds a line close to the limit once, if it does not change it.
#[tokio::test]
async fn sed_carries_one_line_as_long_as_the_live_byte_limit() {
    const LIMIT: usize = 1_000_000;
    for (script, len) in [
        ("sed s/a/b/ < /line | wc -c", 850_001),
        ("{ cat /line | sed s/a/b/; } | wc -c", 850_001),
        ("{ sed '' < /line; } | wc -c", 850_001),
        ("sed -n p < /half | wc -c", 400_001),
        ("sed 's/x/yy/' < /half | wc -c", 400_002),
        ("sed '$!d' < /tail | wc -c", 850_001),
    ] {
        let mut bash =
            with_execution(ExecutionLimits::new().max_live_intermediate_bytes(LIMIT as u64));
        for (name, head, line) in [
            ("/line", "", 850_000),
            ("/half", "", 400_000),
            ("/tail", "one\ntwo\n", 850_000),
        ] {
            let content = format!("{head}{}\n", "x".repeat(line));
            bash.fs()
                .write_file(std::path::Path::new(name), content.as_bytes())
                .await
                .unwrap();
        }
        let r = bash
            .exec(script)
            .await
            .unwrap_or_else(|e| panic!("{script}: {e}"));
        assert_eq!(
            (&*r.stdout, r.exit_code),
            (&*format!("{len}\n"), 0),
            "{script} {}",
            r.stderr
        );
    }
}

/// What a filter that frees its input does not read stays for the next one.
#[tokio::test]
async fn filters_that_take_stdin_leave_what_they_do_not_read() {
    for (script, expected) in [
        ("{ sed 1q; cat; } < /three", "1\n2\n3\n"),
        ("{ sed -n 2q; tr 3 z; } < /three", "z\n"),
        // A here-string is a pipe, where sed takes a whole block.
        ("{ sed 1q; cat; } <<< $'1\n2\n3'", "1\n"),
        ("{ sed -u 1q; cat; } <<< $'1\n2\n3'", "1\n2\n3\n"),
        ("{ expand /f; cat; } <<< in", "f\nin\n"),
        ("{ dd bs=1 count=2 status=none; cat; } <<< abcd", "abcd\n"),
        ("{ tr a b; cat; echo end; } <<< a", "b\nend\n"),
        ("tr() { echo mine; }; { tr a b; cat; } <<< a", "mine\na\n"),
        (
            "while read -r l; do echo \"$l\" | sed s/a/b/; done <<< $'a\na'",
            "b\nb\n",
        ),
        (
            "while read -r l; do sed s/a/b/; done <<< $'a\na\na'",
            "b\nb\n",
        ),
        ("sed p - - <<< a", "a\na\na\na\n"),
        ("sed 'r /dev/stdin' /f <<< a", "f\na\n"),
        ("sed s/a/b/ /dev/stdin <<< a", "b\n"),
        ("builtin command tr a b <<< a", "b\n"),
    ] {
        let mut bash = Bash::new();
        for (name, content) in [("/f", "f\n"), ("/three", "1\n2\n3\n")] {
            bash.fs()
                .write_file(std::path::Path::new(name), content.as_bytes())
                .await
                .unwrap();
        }
        let r = bash.exec(script).await.unwrap();
        assert_eq!(r.stdout, expected, "{script} {}", r.stderr);
    }
}

/// `cat` shares stdin that starts its output; what follows still follows.
#[tokio::test]
async fn cat_keeps_the_order_of_stdin_and_files() {
    let script = r#"
        echo f > f; : > empty
        { echo in | cat - f; }
        { echo in | cat f -; }
        { echo in | cat - -; }
        { echo in | cat empty - empty f; }
        { printf '\377a' | cat - f | od -An -tx1; }
        { echo in | cat -n - f; }
        { echo in | cat - missing 2>/dev/null; echo $?; }
        { read -r a; cat; } <<< $'one\ntwo'
        x=$(echo in | cat); echo "$x"
    "#;
    let result = plain().exec(script).await.unwrap();
    assert_eq!(
        result.stdout,
        "in\nf\nf\nin\nin\nin\nf\n ff 61 66 0a\n     1\tin\n     2\tf\nin\n1\ntwo\nin\n",
        "{}",
        result.stderr
    );
}

/// A command's own cap is as loud as an interpreter limit (#3228, #3229): with
/// the limits a library host gets by default, output past 1 MiB is whole, or
/// the command fails. `ls`, `rg` and others stopped at 1 MiB with status 0, and
/// the CLI's larger limits hid it.
#[tokio::test]
async fn command_output_past_one_mebibyte_is_whole_or_an_error() {
    // `f` is 1.6 MB: 20,000 lines of 80 bytes with a tab and a space in each.
    // `j` is the same data as JSON, and `d` a folder of 6,000 long names.
    const SETUP: &str = r#"
        awk 'BEGIN { for (i = 0; i < 40; i++) x = x "x"
                     for (i = 0; i < 20000; i++) printf "%06d\t%s y%s\n", i, x, substr(x, 1, 30) }' > f
        awk 'BEGIN { print "["
                     while ((getline l < "f") > 0) { gsub(/\t/, " ", l); printf "%s\"%s\"", c, l; c = ",\n" }
                     print "]" }' > j
    "#;
    const COMMANDS: &[&str] = &[
        "cat f",
        "tac f",
        "rev f",
        "nl f",
        "sort -r f",
        "sort -u f",
        "uniq f",
        "uniq -c f",
        "head -n 19999 f",
        "tail -n 19999 f",
        "head -c 1500000 f",
        "tail -c 1500000 f",
        "cut -f2 f",
        "cut -c1-70 f",
        "tr x z < f",
        "fold -w 20 f",
        "fmt f",
        "expand f",
        "expand -t 40 f",
        "unexpand -a f",
        "paste f f",
        "paste -s f",
        "column -t f",
        "sed 's/y/z/' f",
        "sed -n p f",
        "sed 'r /dev/null' f",
        "awk '{ print $2, $1 }' f",
        "awk '{ s = s $0 } END { print s }' f",
        "grep x f",
        "grep -n y f",
        "grep -v z f",
        "grep -o 'x*' f",
        "rg x f",
        "rg -n y f",
        "rg -v z f",
        "rg --passthru y f",
        "rg --json x f",
        "xargs -n 3 echo < f",
        "tee g < f",
        "comm f f",
        "join f f",
        "diff f /dev/null",
        "od -c f",
        "xxd f",
        "hexdump -C f",
        "strings f",
        "base64 f",
        "base32 f",
        "basenc --base16 f",
        "base64 f | base64 -d",
        "gzip -c f | gzip -dc",
        "bzip2 -c f | bzip2 -dc",
        "shuf --random-source=f f | sort",
        "split -b 100000 --filter=cat f",
        "iconv -f utf-8 -t utf-16 f",
        "printf '%s\\n' \"$(cat f)\"",
        "echo \"$(cat f)\"",
        "seq -w 1 200000",
        "seq 1 200000 | factor",
        "seq 1 200000 | numfmt --to=si",
        "jq . j",
        "jq -c '.[]' j",
        "yq . j",
        "ls d",
        "ls -l d",
        "ls -R d",
        "find d",
        "find d -name 'n*' -printf '%p %s\\n'",
        "tree d",
        "rg --files d",
        "rg -c . d",
        "du -a d | sort",
        "stat -c '%n %s' d/*",
        "wc -c d/*",
        "file d/*",
        "ls -d d/*",
        "cat -A f",
        "pr -t f",
        "tsort f",
        "dd if=f bs=64k",
        "sha256sum d/*",
        "md5sum d/*",
        "bc < n",
    ];
    async fn shell(limits: ExecutionLimits) -> Bash {
        let mut shell = with_execution(limits);
        let fs = shell.fs();
        let dir = std::path::Path::new("/home/sandbox");
        fs.mkdir(&dir.join("d"), true).await.unwrap();
        let written = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for i in 0..6_000 {
            let name = format!("d/n{i:04}{}", "-".repeat(200));
            let file = dir.join(name);
            fs.write_file(&file, b"1\n").await.unwrap();
            // The two shells are compared, and `ls -l` prints the minute.
            fs.set_modified_time(&file, written).await.unwrap();
        }
        let numbers = "123456789 * 987654321\n".repeat(60_000);
        fs.write_file(&dir.join("n"), numbers.as_bytes())
            .await
            .unwrap();
        let setup = shell
            .exec(&format!("cd /home/sandbox\n{SETUP}"))
            .await
            .unwrap();
        assert_eq!(setup.exit_code, 0, "{}", setup.stderr);
        shell
    }
    let mut free = shell(
        ExecutionLimits::new()
            .max_stdout_bytes(100_000_000)
            .max_live_intermediate_bytes(1_000_000_000)
            .max_aggregate_input_bytes(1_000_000_000)
            .max_word_split_bytes(100_000_000)
            .max_commands(1_000_000),
    )
    .await;
    let mut default = shell(ExecutionLimits::new()).await;

    let mut silent = Vec::new();
    let mut whole = 0;
    for command in COMMANDS {
        // Into a file: what a script prints itself has its own limit.
        let script = format!("{command} > out 2> /dev/null; echo $?; cksum < out");
        let want = free.exec(&script).await.unwrap().stdout;
        match default.exec(&script).await {
            Err(_) => {}
            Ok(r) if r.stdout == want => whole += 1,
            Ok(r) if !r.stdout.lines().any(|line| line == "0") => {}
            Ok(r) => silent.push(format!(
                "{script}\n   got {:?}, without the limit {want:?}",
                r.stdout
            )),
        }
    }
    assert!(whole > COMMANDS.len() / 2, "only {whole} runs were whole");
    assert!(
        silent.is_empty(),
        "cut with status 0:\n{}",
        silent.join("\n")
    );
}
