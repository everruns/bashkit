//! Generated guard for THREAT[TM-DOS-026] and its siblings: a script that leads
//! back to itself ends with an error, not with the host process.
//!
//! Every evaluator has a depth limit, but a limit only holds while it is passed
//! along. One that starts afresh when evaluation is entered again (a nameref
//! inside a subscript inside arithmetic, #3261) lets the native stack overflow,
//! and that kills all tenants of the process. The fuzz targets do not find
//! this: they feed text to one evaluator and never set up a reference first.
//!
//! - `reference_cycles_end`: a variable that refers to itself through each kind
//!   of reference, in each place that reads or writes a variable.
//! - `self_calls_end`: everything that can start itself again: functions,
//!   traps, aliases, files, callbacks and the languages of the builtins.
//!
//! - `deep_programs_end`: text that nests deeper than any limit, or chains as
//!   many operators, for every language and format that a builtin parses.
//!
//! The scripts run in a child process, on the stack of an ordinary thread.
//! Extend `REFERENCES` or `USES` with new syntax, `SELF_CALLS` with whatever
//! runs or expands stored text, `NESTED` with whatever parses it.

use super::bounded_child::{EMBEDDING_STACK, is_child};
use bashkit::{Bash, ExecutionLimits};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Names the directory where each thread of the child notes what it runs.
const CHILD: &str = "BASHKIT_SELF_REFERENCE_CHILD";

/// What the nameref `z` stands for; `y` stands for `i[z]`.
const REFERENCES: &[&str] = &[
    "b[z]",
    "i[z]",
    "i[i[z]]",
    "i[$z]",
    "i[${z}]",
    "i[${!z}]",
    "i[${z:z}]",
    "i[$((z))]",
    "c[$z]",
    "c[${z:-$z}]",
    "c[${c[$z]}]",
    "i[${z/a/$z}]",
    "i[${#z}]",
    "i[${z@A}]",
    "i[${z@P}]",
    "i[z=z]",
    "i[z?z:z]",
    "i[-z]",
    "i[y]",
    "i[${y}]",
    "i[$(echo $z)]",
];

const USES: &[&str] = &[
    "echo $z",
    "echo ${!z}",
    "echo ${z:z:z}",
    "echo ${i[z]}",
    "echo ${#z}",
    "echo ${z/a/$z}",
    "echo ${z@A}",
    "echo ${z^^}",
    "echo ${z:=1}",
    "echo \"${i[@]:z:z}\"",
    "z=1",
    "z+=(1)",
    "z=(1 2)",
    "i[z]+=1",
    "declare z=1",
    "declare -i z=z",
    "declare -p z",
    "export z=1",
    "unset z",
    "read z <<< 1",
    "printf -v z a",
    "mapfile z <<< a",
    "let z=z",
    "for z in 1 2; do :; done",
    "f() { local -n q=z; echo $q; }; f",
    "echo $((z=z+1))",
    "((z++))",
    "for ((z=0;z<2;z++)); do :; done",
    "[[ -v z ]]",
    "[[ z -eq 1 ]]",
    "test -v z",
    "case $z in $z) ;; esac",
    "select z in a; do break; done <<< 1",
    "set -u; echo $z",
    "PS4='$z'; set -x; :",
    "declare -n w=z; echo $((w)) $w",
    "cat <<< $z > $z",
    "getopts a z -a",
    "{ :; } {z}> /f",
];

const SELF_CALLS: &[&str] = &[
    // Values that name themselves
    "x=x; echo $((x))",
    "x=y; y=x; echo $((x)); declare -i v=x",
    "x='a[x]'; echo $((x)); [[ x -eq 1 ]]; echo ${a[x]}",
    "x='${x@P}'; echo \"${x@P}\"",
    "x='$(echo \"${x@P}\")'; echo \"${x@P}\"",
    "x='${!x}'; echo \"${!x}\"",
    "declare -n a=b; declare -n b=a; echo $a; a=1; unset a",
    "declare -A m; m[k]='m[$((m[k]))]'; echo $((m[k]))",
    "x='eval \"$x\"'; eval \"$x\"",
    "x='bash -c \"$x\"'; export x; bash -c \"$x\"",
    // Functions, in each way to call one
    "f() { f; }; f",
    "f() { echo $(f); }; f",
    "f() { (f); }; f",
    "f() { f | cat; }; f",
    "f() { cat <(f); }; f",
    "f() { f & wait; }; f",
    "f() { eval f; }; f",
    "f() { command eval f; }; f",
    "f() { [[ $(f) ]]; }; f",
    "f() { echo $((a[$(f)])); }; f",
    "f() { local x=$(f); }; f",
    "f() { cat <<< $(f); }; f",
    "f() { case $(f) in esac; }; f",
    "f() { while f; do :; done; }; f",
    "f() { if f; then :; fi; }; f",
    "f() { ! f; }; f",
    "f() { time f; }; f",
    "f() { { f; }; }; f",
    "f() { f() { g; }; g() { f; }; f; }; f",
    "f() { f; } > /f; f",
    "f() { coproc f; wait; }; f",
    "f() { env x=1 bash -c \"$(declare -f f); f\"; }; f",
    // Hooks of the shell
    "trap 'trap - ERR; false' ERR; false",
    "trap 'false' ERR; false",
    "set -E; f() { false; }; trap f ERR; f",
    "trap ':; f' DEBUG; f() { :; }; f",
    "set -T; f() { :; }; trap f DEBUG; f",
    "set -T; f() { :; }; trap f RETURN; f",
    "trap 'exit' EXIT; exit",
    "trap '(exit)' EXIT; (exit)",
    "trap 'kill -USR1 $$' USR1; kill -USR1 $$; :",
    "command_not_found_handle() { nosuch; }; nosuch",
    "PS4='$(set -x; :)'; set -x; :",
    "PS4='${PS4@P}'; set -x; :",
    "PS4='$PS4'; set -x; :",
    "f() { set -x; :; }; PS4='$(f)'; set -x; :",
    "PROMPT_COMMAND='eval \"$PROMPT_COMMAND\"'; eval \"$PROMPT_COMMAND\"",
    "shopt -s expand_aliases; alias a=a; a",
    "shopt -s expand_aliases\nalias a='b ' b='a '\na b",
    "shopt -s expand_aliases\nalias a='$(a)'\na",
    "f() { compgen -F f x; }; compgen -F f x",
    "f() { compgen -W '$(f)' x; }; f",
    "complete -F f c; f() { compgen -F f; }; compgen -F f",
    "f() { mapfile -c 1 -C f a <<< x; }; f",
    "f() { trap f EXIT; exit; }; f",
    // Files
    "echo '. /s' > /s; . /s",
    "echo 'source /s' > /s; bash /s",
    "echo '/s' > /s; chmod +x /s; /s",
    "echo 'bash /s' > /s; bash /s",
    "echo 'echo $(. /s)' > /s; . /s",
    "echo 'cat /s | sh' > /s; sh /s",
    "ln -s b a; ln -s a b; cat a; cd a; ls -L a; realpath a; find -L .; cp -rL a c",
    "mkdir d; ln -s .. d/up; find -L . | tail -1; ls -LR | tail -1; du -L; grep -r x .; cp -rL d e",
    "ln -s a a; echo > a; . ./a; [ -e a ]; readlink -f a; rm a",
    "exec 3>&1; for i in {1..5}; do exec 3>&3; done; echo a >&3",
    // Commands that run commands
    "find / -maxdepth 0 -exec sh -c 'f() { find / -maxdepth 0 -exec sh -c f \\;; }; f' \\;",
    "f() { echo x | xargs -I{} bash -c \"$(declare -f f); f\"; }; f",
    "echo 'timeout 5 sh /s' > /s; sh /s",
    "echo 'nohup nice sh /s' > /s; sh /s",
    "echo 'flock /l sh /s' > /s; sh /s",
    "printf 'a = $(a)\\nall:\\n\\techo $(a)\\n' > m; make -f m",
    "printf 'a = $(b)\\nb = $(call a)\\nall: ; echo $(a)\\n' > m; make -f m",
    "printf 'include m\\n' > m; make -f m",
    "printf 'all:\\n\\tmake -f m\\n' > m; make -f m",
    "printf 'all:\\n\\t$(MAKE) -f m\\n' > m; make -f m",
    "printf 'a: b\\nb: a\\n' > m; make -f m",
    "printf 'define f\\n$(call f)\\nendef\\n$(eval $(call f))\\nall:;\\n' > m; make -f m",
    "printf 'x := $(shell make -f m)\\nall:;\\n' > m; make -f m",
    // Languages of builtins
    "awk 'function f(n) { return f(n + 1) } BEGIN { f(1) }'",
    "awk 'function f(n) { return a[f(n)] } BEGIN { f(1) }'",
    "awk 'function f(n) { g(n) } function g(n) { f(n) } BEGIN { f(1) }'",
    "echo 'BEGIN { system(\"awk -f /p\") }' > /p; awk -f /p",
    "echo 'BEGIN { \"awk -f /p\" | getline x }' > /p; awk -f /p",
    "jq -n 'def f: 1 + f; f'",
    "jq -n 'def f: [f]; f'",
    "jq -n 'def f(g): f(g | g); f(1)'",
    "jq -n 'def f: f; f'",
    "jq -n '[limit(3; repeat(1))] | walk(.)'",
    "jq -n 'reduce range(100000) as $i (null; [.]) | tojson | length'",
    "printf 'a: &a\\n  b: *a\\n' | yq .",
    "printf 'a: &a [*a, *a]\\n' | yq '.a'",
    "sed ':a; ba' <<< x",
    "sed 'H;G;D' <<< x",
    "echo 's/x/x/;e sed -f /p /p' > /p; sed -f /p /p",
    "python3 -c 'def f(): f()\nf()'",
    "python3 -c 'a = []; a.append(a); print(repr(a), str(a)); a == [a]'",
    "python3 -c 'class A:\n  def __repr__(s): return repr(s)\nrepr(A())'",
    "node -e 'function f() { f() } f()'",
    "node -e 'const a = {}; a.a = a; console.log(a); JSON.stringify(a)'",
    "node -e 'const o = { get x() { return this.x } }; o.x'",
    "node -e 'const o = { toString() { return `${this}` } }; `${o}`'",
    "sqlite3 :memory: 'with recursive t(x) as (select 1 union all select x+1 from t) select count(*) from t'",
    "sqlite3 :memory: 'pragma recursive_triggers=on; create table t(a); create trigger g after insert on t begin insert into t values(new.a+1); end; insert into t values(1)'",
    "sqlite3 a.db 'create view v as select 1 a; drop view v; create view v as select * from w; create view w as select * from v; select * from v'",
    "echo '.read /r' > /r; sqlite3 :memory: '.read /r'",
    "sqlite3 a.db '.shell sqlite3 a.db .shell'",
    "echo '{{> p}}' > p; template p",
    "man man | man -; help help; type type; command command command echo a",
];

/// Text repeated in front, in the middle, and repeated behind.
type Shape = (&'static str, &'static str, &'static str);

/// Commands that parse the file `/p`, and what nests in their language.
const NESTED: &[(&[&str], &[Shape])] = &[
    (
        &["jq -n -f /p", "yq -n \"$(cat /p)\" "],
        &[
            ("(", "1", ")"),
            ("[", "1", "]"),
            ("{a: ", "1", "}"),
            ("\"\\(", "1", ")\""),
            ("[1, ", "1", "]"),
            ("1, ", "1", ""),
            (". | ", "1", ""),
            ("1 + ", "1", ""),
            ("1 - (", "1", ")"),
            ("-", "1", ""),
            ("1 // ", "1", ""),
            ("true and ", "1", ""),
            ("1 as $x | ", "1", ""),
            ("1 as [$x] ?// $x | ", "1", ""),
            ("label $x | ", "1", ""),
            ("try ", "1", ""),
            ("if 1 then ", "1", " else 1 end"),
            ("if 1 then 1 else ", "1", " end"),
            ("def f: ", "1", "; f"),
            ("def f: 1; ", "1", ""),
            ("reduce 1 as $x (0; ", "1", ")"),
            (".[", "0", "]"),
            (".a |= ", "1", ""),
            ("path(", ".", ")"),
        ],
    ),
    (
        &["awk -f /p"],
        &[
            ("BEGIN { x = ", "1", " }"),
            ("BEGIN { x = 1 } ", "", ""),
            ("BEGIN { if (1) ", "x = 1", "}"),
            ("function f(x) { ", "", " }"),
        ],
    ),
    (
        &[
            "awk \"BEGIN { print $(cat /p) }\"",
            "bc < /p",
            "python3 /p",
            "node /p",
            "sqlite3 :memory: \"select $(cat /p)\"",
            "expr $(cat /p)",
            "echo $(( $(cat /p) ))",
            "eval \"(( $(cat /p) ))\"",
            "eval \"[[ $(cat /p) ]]\"",
            "test $(cat /p)",
            "find / $(cat /p)",
            "bash /p",
        ],
        &[
            ("(", "1", ")"),
            ("( ", "1", " )"),
            ("-", "1", ""),
            ("- ", "1", ""),
            ("!", "1", ""),
            ("! ", "1", ""),
            ("~", "1", ""),
            ("not ", "1", ""),
            ("1 + ", "1", ""),
            ("1+", "1", ""),
            ("2 ^ ", "1", ""),
            ("2 ** ", "1", ""),
            ("1 ? 1 : ", "1", ""),
            ("1 ? ", "1", " : 1"),
            ("1 = ", "1", ""),
            ("a = ", "1", ""),
            ("a[", "1", "]"),
            ("[", "1", "]"),
            ("{", "1", "}"),
            ("{ ", "1", "; }"),
            ("1 and ", "1", ""),
            ("1 && ", "1", ""),
            ("1, ", "1", ""),
            ("\"\" || ", "1", ""),
            ("f(", "1", ")"),
            ("length(", "1", ")"),
            ("x => ", "1", ""),
            ("lambda: ", "1", ""),
            ("case when 1 then ", "1", " end"),
            ("(select ", "1", ")"),
            ("if 1: ", "1", ""),
            ("if (1) ", "1", ""),
            ("if :; then ", ":", "; fi"),
            ("$(", ":", ")"),
            ("${u:-", "1", "}"),
            ("$((", "1", "))"),
            ("eval ", ":", ""),
            ("command ", ":", ""),
            ("builtin ", ":", ""),
            ("time ", ":", ""),
            ("a | ", ":", ""),
            (": && ", ":", ""),
            ("f() { ", ":", "; }"),
            ("-not ", "-true", ""),
            ("-true -o ", "-true", ""),
            ("`${", "1", "}`"),
            (".a", "", ""),
        ],
    ),
    (
        &["sed -f /p /p"],
        &[
            ("{", "p", "}"),
            ("/a/{\n", "p", "\n}"),
            ("s/a/b/;", "p", ""),
        ],
    ),
    (
        &[
            "grep -E -f /p /p",
            "grep -P -f /p /p",
            "rg -f /p /p",
            "sed -E \"s/$(cat /p)/b/\" /p",
            "awk \"/$(cat /p)/\" /p",
            "[[ aaa =~ $(cat /p) ]]",
            "[[ aaa == $(cat /p) ]]",
            "shopt -s extglob; echo ${PATH#$(cat /p)}",
            "ls $(cat /p)",
            "find / -maxdepth 1 -name \"$(cat /p)\"",
            "jq -n --rawfile p /p '\"aaa\" | test($p)'",
            "echo $(cat /p)",
            "eval \"echo $(cat /p)\"",
        ],
        &[
            ("(", "a", ")"),
            ("(a", "a", ")*"),
            ("(?:", "a", ")"),
            ("(?=", "a", ")"),
            ("a|", "a", ""),
            ("a*", "a", ""),
            ("[[:alpha:]]", "a", ""),
            ("@(", "a", ")"),
            ("!(", "a", ")"),
            ("*(a|", "a", ")"),
            ("{a,", "a", "}"),
        ],
    ),
    (
        &[
            "jq . /p",
            "jq -c --stream . /p",
            "jq -R 'fromjson' /p",
            "yq . /p",
            "yq -p json . /p",
            "yq -p toml . /p",
            "yq -p xml . /p",
            "python3 -c 'import json; json.load(open(\"/p\"))'",
            "python3 -c 'import tomllib; tomllib.load(open(\"/p\", \"rb\"))'",
            "node -e 'JSON.parse(require(\"fs\").readFileSync(\"/p\", \"utf8\"))'",
            "sqlite3 :memory: \"select json('$(cat /p)')\"",
            "json get a < /p",
            "tomlq . /p",
            "template /p",
            "make -f /p",
            "markkit /p",
            "csv headers /p",
        ],
        &[
            ("[", "1", "]"),
            ("{\"a\": ", "1", "}"),
            ("- ", "1", ""),
            ("a: {", "", "}"),
            ("a = [", "1", "]"),
            ("a.", "a = 1", ""),
            ("<a>", "", "</a>"),
            ("&a [", "1", "]"),
            ("{{#if a}}", "", "{{/if}}"),
            ("{{#each a}}", "", "{{/each}}"),
            ("$(a ", ":", ")"),
            ("ifdef A\n", "a:", "\nendif"),
        ],
    ),
];

/// Far beyond every limit, and past what a 2 MiB stack holds at 256 bytes a
/// level. The first is near where limits lie.
const NESTED_LEVELS: &[usize] = &[900, 9000];

/// Run `scripts` on small stacks. Returns when each has ended.
fn run_all(scripts: Vec<String>, notes: &Path) {
    let queue = Arc::new(Mutex::new(scripts.into_iter()));
    let threads: Vec<_> = (0..std::thread::available_parallelism().map_or(2, usize::from))
        .map(|i| {
            let queue = queue.clone();
            let note = notes.join(i.to_string());
            std::thread::Builder::new()
                .stack_size(EMBEDDING_STACK)
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("runtime");
                    loop {
                        let next = queue.lock().expect("lock").next();
                        let Some(script) = next else { return };
                        std::fs::write(&note, &script).expect("note");
                        runtime.block_on(run_one(&script));
                        std::fs::write(&note, "").expect("note");
                    }
                })
                .expect("spawn")
        })
        .collect();
    for thread in threads {
        thread.join().expect("no script panics the shell");
    }
}

async fn run_one(script: &str) {
    #[allow(unused_mut)]
    let mut builder = Bash::builder()
        // Endless loops end here; what this test looks for ends much earlier.
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(2)))
        .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
        .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1");
    #[cfg(feature = "cpython")]
    {
        builder = builder.cpython();
    }
    #[cfg(all(feature = "python", not(feature = "cpython")))]
    {
        builder = builder.python();
    }
    #[cfg(feature = "typescript")]
    {
        builder = builder.typescript();
    }
    #[cfg(feature = "sqlite")]
    {
        builder = builder.sqlite();
    }
    let mut bash = builder.build();
    // An error is a fine answer. The limit may be late, but it must come.
    tokio::time::timeout(Duration::from_secs(60), bash.exec(script))
        .await
        .unwrap_or_else(|_| panic!("the time limit does not stop {script:?}"))
        .ok();
}

/// Run the test `child` of this binary in a process of its own, and name the
/// scripts that were running when it died.
fn supervise(child: &str) {
    let notes = tempfile::tempdir().expect("temp dir");
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .env(CHILD, notes.path())
        .env("LLVM_PROFILE_FILE", bashkit::testing::child_profile_path())
        .stdin(Stdio::null())
        .output()
        .expect("run child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && stdout.contains("1 passed") {
        return;
    }
    let running: Vec<String> = std::fs::read_dir(notes.path())
        .expect("notes")
        .filter_map(|note| std::fs::read_to_string(note.ok()?.path()).ok())
        .filter(|script| !script.is_empty())
        .collect();
    let stderr = String::from_utf8_lossy(&output.stderr);
    panic!(
        "a self-referring script killed the process ({}). One of these:\n{}\n{}",
        output.status,
        running
            .iter()
            .map(|script| match script.char_indices().nth(200) {
                // A long script nests; its command is at the end.
                Some((at, _)) => format!(
                    "{} ... {}",
                    &script[..at],
                    script.lines().last().unwrap_or_default()
                ),
                None => script.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n---\n"),
        stderr.lines().take(20).collect::<Vec<_>>().join("\n")
    );
}

fn notes() -> std::path::PathBuf {
    std::env::var_os(CHILD).expect("set by the parent").into()
}

#[test]
fn reference_cycles_end() {
    supervise("self_reference_tests::reference_cycles_child");
}

#[test]
fn reference_cycles_child() {
    if is_child(CHILD) {
        let scripts = REFERENCES
            .iter()
            .flat_map(|reference| {
                USES.iter().map(move |usage| {
                    format!(
                        "i=(5 6); declare -A c; t='{reference}'; declare -n z=\"$t\"; \
                         declare -n y='i[z]'; {usage}"
                    )
                })
            })
            .collect();
        run_all(scripts, &notes());
    }
}

#[test]
fn self_calls_end() {
    supervise("self_reference_tests::self_calls_child");
}

#[test]
fn self_calls_child() {
    if is_child(CHILD) {
        run_all(
            SELF_CALLS.iter().map(|s| (*s).to_string()).collect(),
            &notes(),
        );
    }
}

#[test]
fn deep_programs_end() {
    supervise("self_reference_tests::deep_programs_child");
}

/// The limits stop nesting, not length, and leave room for real use.
#[tokio::test]
async fn long_operand_chains_are_not_nesting() {
    let mut bash = Bash::new();
    let result = bash
        .exec(
            r#"
mkdir /d; touch /d/a /d/b
names=(); empty=()
for i in {1..3000}; do names+=(-name "x$i" -o); empty+=(-z x -o); done
find /d "${names[@]}" -name a
test "${empty[@]}" -n y; echo $?
open=(); close=()
for i in {1..150}; do open+=("("); close+=(")"); done
expr "${open[@]}" 1 + 2 "${close[@]}"
test "${open[@]}" 1 -eq 1 "${close[@]}"; echo $?
find /d "${open[@]}" -name b "${close[@]}"
open+=("${open[@]}"); close+=("${close[@]}")
expr "${open[@]}" 1 "${close[@]}" 2>&1; echo $?
test "${open[@]}" 1 -eq 1 "${close[@]}" 2> /dev/null; echo $?
find /d "${open[@]}" -name b "${close[@]}" 2>&1; echo $?
"#,
        )
        .await
        .expect("exec");
    assert_eq!(
        result.stdout,
        "/d/a\n0\n3\n0\n/d/b\n\
         expr: expression nested too deeply (max 200 levels)\n2\n\
         2\n\
         find: expression nested too deeply (max 200 levels)\n1\n"
    );
}

#[tokio::test]
async fn chained_prefixes_have_a_limit() {
    // `exec` runs programs only, but a file can have its name.
    let setup = "mkdir /b; echo : > /b/exec; chmod +x /b/exec; PATH=/b:$PATH";
    for (prefix, command) in [
        ("command", "true"),
        ("command -p", "true"),
        ("builtin", "true"),
        ("builtin command", "true"),
        ("exec", "/b/exec"),
    ] {
        for (words, status) in [(8, 0), (900, 1)] {
            let chain = format!("{prefix} ").repeat(words);
            let script = format!("{setup}; x='{chain}'; $x {command}");
            let result = Bash::new().exec(&script).await.expect("exec");
            let refused = result.stderr.contains(": nested too deeply");
            let got = (result.exit_code, refused);
            assert_eq!(got, (status, status == 1), "{prefix}: {}", result.stderr);
        }
    }
}

#[test]
fn deep_programs_child() {
    if is_child(CHILD) {
        let mut scripts = Vec::new();
        for (commands, shapes) in NESTED {
            for (open, middle, close) in *shapes {
                for levels in NESTED_LEVELS {
                    let (open, close) = (open.repeat(*levels), close.repeat(*levels));
                    for command in *commands {
                        scripts.push(format!(
                            "cat > /p <<'END'\n{open}{middle}{close}\nEND\n{command}"
                        ));
                    }
                }
            }
        }
        run_all(scripts, &notes());
    }
}
