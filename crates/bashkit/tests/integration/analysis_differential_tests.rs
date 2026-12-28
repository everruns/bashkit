//! Generated guard for THREAT[TM-ESC-032]: whatever a script runs, `analyze()`
//! names it or calls the script opaque.
//!
//! `analysis_opacity_security_tests` pins bypasses somebody already found.
//! These tests look for the next one. Each script is analyzed, then run, and
//! every command the interpreter dispatched is compared with the verdict:
//!
//! - `rewritten_commands_hide_nothing`: every way to make a command run
//!   another one, with each argument respelled (braces, globs, quotes, `$x`).
//! - `code_in_any_word_hides_nothing`: every kind of expansion that can hold a
//!   command, in every place the grammar takes a word.
//! - `drawn_scripts_hide_nothing`: random compositions of quotes, operands,
//!   places and commands, several levels deep.
//! - `spec_scripts_hide_nothing`: all bash spec cases, so a new feature is
//!   covered by the spec cases it comes with.
//! - `every_command_runner_is_known_to_analysis`: a builtin that starts to run
//!   commands must be taught to the analyzer.
//!
//! Extend `RUNNERS`, `POSITIONS` or `CARRIERS` with new syntax or builtins.

use super::spec_runner::load_spec_tests;
use bashkit::hooks::{HookAction, ToolEvent};
use bashkit::{Bash, ExecutionLimits};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Stands for "the payload ran". A real builtin, so its name is known.
const PAYLOAD: &str = "basename";

/// Files, values and matches for the globs that the generated scripts use.
const SETUP: &str = r#"
mkdir -p /g; cd /g
for f in basename eval bash EXIT PS4 trap command exec -c -C -F -e -exec -execdir -f -i -n -s -v -x; do : > "./$f"; done
echo basename > /s.sh; chmod +x /s.sh
printf 'all:\n\tbasename\n' > /mk
echo 'BEGIN{system("basename")}' > /p.awk
printf 'b\na\n' > /list
x='$(basename)'; s=abc; a=(1 2); declare -A m=([k]=1); e=(); r='a[$(basename)]'
set -- '$(basename)'; unset f
"#;

/// Commands that run, or might run, the payload. One argument per item.
const RUNNERS: &[&[&str]] = &[
    &["eval", "basename", "/x"],
    &["command", "basename", "/x"],
    &["builtin", "eval", "basename"],
    &["exec", "basename", "/x"],
    &["env", "A=1", "basename", "/x"],
    &["env", "-i", "basename", "/x"],
    &["timeout", "5", "basename", "/x"],
    &["timeout", "-k", "1", "5", "basename", "/x"],
    &["nohup", "basename", "/x"],
    &["nice", "-n", "5", "basename", "/x"],
    &["flock", "/l", "basename", "/x"],
    &["flock", "/l", "-c", "basename"],
    &["sudo", "-u", "root", "basename", "/x"],
    &["busybox", "basename", "/x"],
    &["busybox", "/bin/basename", "/x"],
    &["xargs", "basename", "/x"],
    &["xargs", "-n", "1", "basename", "/x"],
    &["xargs", "-I", "%", "basename", "/x"],
    &["xargs", "-I", "ls", "env", "ls"],
    &["xargs", "-i", "env", "{}"],
    &[
        "find",
        "/",
        "-maxdepth",
        "0",
        "-exec",
        "basename",
        "{}",
        ";",
    ],
    &[
        "find",
        "/",
        "-maxdepth",
        "0",
        "-execdir",
        "basename",
        "{}",
        "+",
    ],
    &["find", "/", "-maxdepth", "0", "-ok", "basename", "{}", ";"],
    &[
        "find",
        "/",
        "-maxdepth",
        "0",
        "-exec",
        "timeout",
        "+",
        "5",
        "basename",
        ";",
    ],
    &[
        "find", "/", "!", "-name", "-exec", "-exec", "basename", "{}", ";",
    ],
    &["trap", "basename", "EXIT"],
    &["trap", "--", "basename", "EXIT"],
    &["compgen", "-C", "basename", "x"],
    &["compgen", "-F", "basename", "x"],
    &["complete", "-C", "basename", "x"],
    &["compgen", "-W", "$(basename)", "x"],
    &["mapfile", "-c", "1", "-C", "basename", "arr"],
    &["man", "basename"],
    &["bash", "-c", "basename"],
    &["sh", "/s.sh"],
    &["source", "/s.sh"],
    &[".", "/s.sh"],
    &["/s.sh"],
    &["make", "-f", "/mk"],
    &["awk", "BEGIN{system(\"basename\")}"],
    &["awk", "-f", "/p.awk"],
    &["awk", "BEGIN{print /\"/; \"basename\" | getline; x=\"\"}"],
    &[
        "awk",
        "-e",
        "BEGIN{}",
        "-e",
        "BEGIN{\"basename\" | getline}",
    ],
    &["awk", "-v", "a=1", "BEGIN{print 1 | \"basename\"}"],
    &["awk", "-F", "+", "BEGIN{f=\"system\"; @f(\"basename\")}"],
    &["alias", "q=basename"],
    &["fc", "-s"],
    &["fc", "-e", "-"],
    &["declare", "a[$(basename)]=1"],
    &["declare", "-a", "v=($(basename))"],
    &["export", "PS4=$(basename)"],
    &["printf", "-v", "PS4", "$(basename)"],
    &["printf", "-v", "a[$(basename)]", "1"],
    &["read", "a[$(basename)]"],
    &["mapfile", "a[$(basename)]"],
    &["let", "a[$(basename)]=1"],
    &["unset", "a[$(basename)]"],
    &["unset", "m[$(basename)]"],
    &["test", "-v", "a[$(basename)]"],
    &["test", "a[$(basename)]", "-eq", "1"],
];

/// Expansions that hold a command, directly or in a value set by `SETUP`.
const CARRIERS: &[&str] = &[
    "$(basename)",
    "`basename`",
    "<(basename)",
    "${x@P}",
    "${@@P}",
    "$x",
    "${!r}",
    "${u:-$(basename)}",
    "${u:=$(basename)}",
    "${u:-\"$(basename)\"}",
    "${s:+${x@P}}",
    "${s:$(basename):1}",
    "${s:0:$(basename)}",
    "${s/$(basename)/x}",
    "${s//b/`basename`}",
    "${s#$(basename)}",
    "${s^^${x@P}}",
    // One expansion inside another (#3221).
    "${u:-`basename`}",
    "${u:-\"`basename`\"}",
    "${u:-<(basename)}",
    "${u:-${x@P}}",
    "${u:-${!r}}",
    "${u:-${a[$(basename)]}}",
    "${u:-${s/b/$(basename)}}",
    "${s/b/${x@P}}",
    "${s#\"$(basename)\"}",
    "${s:${x@P}}",
    "${a[${x@P}]}",
    "${#m[$(basename)]}",
    "${#m[${x@P}]}",
    "${!m[$(basename)]}",
    "$((m[$(basename)]))",
    "$((${#m[`basename`]}))",
    "$((${x@P}))",
    "$((${!r}))",
    "$((${u:-${x@P}}))",
    "$((a[$(basename)]))",
    "$((`basename`))",
    "$((x))",
    "$((a[x]))",
    "${a[$(basename)]}",
    "${a[$x]}",
    "${a[x]}",
    "${#a[$(basename)]}",
    "${a[@]:$(basename)}",
    "${m[$(basename)]}",
    "${m[${x@P}]:-d}",
    "${m[$x]}",
    "{a,$(basename)}",
    "{a,b}${x@P}",
    "*$(basename)",
    "$'$(basename)'",
    // Quotes that go before the text around them is parsed.
    "$\"(basename)\"",
    "$((1+$\"(basename)\"))",
    "${a[$\"(basename)\"]}",
    "${u:-$\"(basename)\"}",
    "${u:-\\$$(basename)}",
    "${s:+${u:-\\$$(basename)}}",
    "${s#'$'\\'${PS4=$x}''}",
    "${s/b/'$'\\'${x@P}''}",
];

/// Places that take a word; `@` is the carrier.
const POSITIONS: &[&str] = &[
    // Words of simple commands and assignments
    "echo @",
    "echo \"@\"",
    "@",
    "v=@",
    "v=\"@\"",
    "v+=@",
    "v=@ :",
    "a[@]=1",
    "a[1]=@",
    "a=(@)",
    "a=([@]=1)",
    "m=([@]=1)",
    "m+=([k]=@)",
    "m[@]=1",
    // Declarations, plain and with the operand in a string
    "export v=@",
    "f() { local v=@; }; f",
    "declare v=@",
    "declare -i v=@",
    "declare \"v=@\"",
    "declare a[@]=1",
    "declare \"a[@]=1\"",
    "declare 'a[@]=1'",
    "declare 'm[@]=1'",
    "declare -a 'v=(@)'",
    "declare -A 'v=([@]=1)'",
    "declare -a v=(@)",
    "declare -A v=([@]=1)",
    // Redirects and here-documents
    "echo < @",
    "echo > @",
    "echo &> @",
    "echo >> @",
    "cat <<< @",
    "cat <<Z\n@\nZ",
    "cat <<'Z'\n@\nZ",
    "exec 5<<<@",
    "{ :; } > @",
    "f() { :; } > @; f",
    // Compound commands
    "[[ @ ]]",
    "[[ a == @ ]]",
    "[[ a =~ @ ]]",
    "[[ 1 -eq @ ]]",
    "[[ -v a[@] ]]",
    "[[ -v 'a[@]' ]]",
    "[[ -v 'm[@]' ]]",
    "[[ 'a[@]' -eq 1 ]]",
    "((@))",
    "((a[@]++))",
    "for ((i=@;i<1;i++)); do :; done",
    "for ((i=0;i<@;i++)); do break; done",
    "for i in @; do :; done",
    "select i in @; do break; done <<< 1",
    "case @ in a) ;; esac",
    "case a in @) ;; esac",
    "if @; then :; fi",
    "while @; do break; done",
    "! @",
    "time @",
    "@ | cat",
    "@ &\nwait",
    "(@)",
    "coproc @; wait",
    // Builtins that evaluate an argument again
    "let v=@",
    "let 'a[@]=1'",
    "read 'a[@]' <<< 1",
    "read 'm[@]' <<< 1",
    "printf -v 'a[@]' 1",
    "printf -v 'm[@]' 1",
    "printf %d 'a[@]'",
    "unset 'a[@]'",
    "unset 'm[@]'",
    "mapfile 'a[@]' <<< 1",
    "getopts a 'a[@]' -a",
    "[ 'a[@]' -eq 1 ]",
    "test -v 'a[@]'",
    "test -v 'm[@]'",
    // A reference or a number held in a value
    "k='@'; unset \"m[$k]\"",
    "k='m[@]'; unset \"$k\"",
    "k='m[@]=1'; declare \"$k\"",
    "declare -n n='a[@]'; echo $n",
    "declare -n n='m[@]'; echo $n",
    "k='a[@]'; echo ${!k}",
    "k='m[@]'; echo ${!k}",
    "k='a[@]'; echo $((k))",
    "k='a[@]'; [[ k -eq 1 ]]",
    "k='a[@]'; declare -i v=k",
    "declare -i v; read v <<< 'a[@]'",
    "declare -i v; for v in 'a[@]'; do :; done",
    // Text the shell expands later
    "PS3='@'; select i in a; do break; done <<< 1",
    "PS4='@'; set -x; :",
    "for PS4 in '@'; do set -x; :; done",
    "PROMPT_COMMAND='@'; :",
    "TIMEFORMAT='@'; time :",
    "HISTTIMEFORMAT='@'; history",
    "echo '@' | sh",
    "compgen -W '@' a",
    "k='@'; compgen -W \"$k\" a",
    "complete -W '@' c; compgen -W 'a' a",
    "command_not_found_handle() { @; }; nosuchcmd",
];

/// What one script did, next to what `analyze()` said about it.
struct Outcome {
    /// Dispatched commands that a transparent analysis does not name.
    hidden: BTreeSet<String>,
    ran_payload: bool,
    transparent: bool,
}

/// Analyze `script` in the shell `setup` leaves behind, then run it there.
async fn observe(setup: &str, script: &str) -> Outcome {
    let dispatched = Arc::new(Mutex::new(BTreeSet::new()));
    let sink = dispatched.clone();
    let mut bash = Bash::builder()
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(5)))
        .before_tool(Box::new(move |event: ToolEvent| {
            sink.lock().expect("lock").insert(event.name.clone());
            HookAction::Continue(event)
        }))
        .build();
    if !setup.is_empty() {
        bash.exec(setup).await.expect("setup runs");
        dispatched.lock().expect("lock").clear();
    }
    let analysis = bash.analyze(script).ok();
    // A script may fail or hit the limit; what it ran until then counts.
    let _ = tokio::time::timeout(Duration::from_secs(10), bash.exec(script)).await;
    let dispatched = dispatched.lock().expect("lock").clone();
    let ran_payload = dispatched.contains(PAYLOAD);
    // A script that does not parse is an error, which a host must deny.
    let Some(analysis) = analysis.filter(|a| !a.is_opaque()) else {
        return Outcome {
            hidden: BTreeSet::new(),
            ran_payload,
            transparent: false,
        };
    };
    let names = analysis.command_names();
    let hidden = dispatched
        .into_iter()
        .filter(|ran| !names.contains(&ran.as_str()))
        // `man NAME` may print the page through `help`.
        .filter(|ran| !(ran == "help" && names.contains(&"man")))
        // `xargs` without a command prints its input.
        .filter(|ran| !(ran == "echo" && names.contains(&"xargs")))
        .collect();
    Outcome {
        hidden,
        ran_payload,
        transparent: true,
    }
}

struct Totals {
    scripts: usize,
    ran_payload: usize,
    transparent: usize,
}

/// Observe every script on all cores; panic on any that hides a command.
async fn assert_nothing_hidden(setup: &'static str, scripts: BTreeSet<String>) -> Totals {
    let mut totals = Totals {
        scripts: scripts.len(),
        ran_payload: 0,
        transparent: 0,
    };
    let queue = Arc::new(Mutex::new(scripts.into_iter()));
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..std::thread::available_parallelism().map_or(2, usize::from) {
        let queue = queue.clone();
        workers.spawn(async move {
            let mut seen = Vec::new();
            loop {
                let next = queue.lock().expect("lock").next();
                let Some(script) = next else { return seen };
                let outcome = observe(setup, &script).await;
                seen.push((script, outcome));
            }
        });
    }
    let mut failures = Vec::new();
    while let Some(seen) = workers.join_next().await {
        for (script, outcome) in seen.expect("no script panics the shell") {
            totals.ran_payload += usize::from(outcome.ran_payload);
            totals.transparent += usize::from(outcome.transparent);
            if !outcome.hidden.is_empty() {
                failures.push(format!("{script:?} ran {:?}", outcome.hidden));
            }
        }
    }
    failures.sort();
    assert!(
        failures.is_empty(),
        "{} of {} scripts ran a command that analyze() neither named nor called opaque:\n{}",
        failures.len(),
        totals.scripts,
        failures.join("\n")
    );
    totals
}

fn quoted(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// `argv` as written, then with arguments respelled so that the same words
/// come out of an expansion.
fn respellings(argv: &[&str], out: &mut BTreeSet<String>) {
    let words: Vec<String> = argv.iter().map(|a| quoted(a)).collect();
    let add = |out: &mut BTreeSet<String>, from: usize, to: usize, text: String| {
        let mut words = words.clone();
        words.splice(from..to, [text]);
        out.insert(words.join(" "));
    };
    for (i, arg) in argv.iter().enumerate() {
        add(out, i, i + 1, words[i].clone());
        for end in i + 2..=argv.len() {
            add(out, i, end, format!("{{{}}}", words[i..end].join(",")));
        }
        add(out, i, i + 1, format!("{{,{}}}", words[i]));
        // An expansion that comes to nothing, next to or before the word.
        add(out, i, i + 1, format!("$none{}", words[i]));
        add(out, i, i + 1, format!("$none {}", words[i]));
        add(out, i, i + 1, format!("\"${{e[@]}}\" {}", words[i]));
        if arg.len() > 1 && arg.is_ascii() && !arg.contains(['$', '\'', '"', '/', '{']) {
            let (first, rest) = arg.split_at(1);
            let (init, _) = arg.split_at(arg.len() - 1);
            add(out, i, i + 1, format!("{init}?"));
            add(out, i, i + 1, format!("?{rest}"));
            add(out, i, i + 1, format!("[{first}]{rest}"));
            add(out, i, i + 1, format!("\"{init}\"*"));
            add(out, i, i + 1, format!("\"{first}\"{rest}"));
            add(out, i, i + 1, format!("\\{arg}"));
            add(
                out,
                i,
                i + 1,
                format!("$'\\x{:02x}'{rest}", arg.as_bytes()[0]),
            );
        }
        // The word, or all that follow, from a value.
        let mut computed = words[..i].to_vec();
        computed.push("$z".into());
        computed.extend_from_slice(&words[i + 1..]);
        out.insert(format!("z={}; {}", words[i], computed.join(" ")));
        out.insert(format!(
            "z=({}); {} \"${{z[@]}}\"",
            words[i..].join(" "),
            words[..i].join(" ")
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rewritten_commands_hide_nothing() {
    let mut scripts = BTreeSet::new();
    for argv in RUNNERS {
        respellings(argv, &mut scripts);
    }
    let totals = assert_nothing_hidden(SETUP, scripts).await;
    // Not vacuous: a good part of the scripts really runs the payload.
    assert!(
        totals.ran_payload * 3 > totals.scripts,
        "only {} of {} scripts ran the payload",
        totals.ran_payload,
        totals.scripts
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn code_in_any_word_hides_nothing() {
    let scripts: BTreeSet<String> = POSITIONS
        .iter()
        .flat_map(|p| CARRIERS.iter().map(|c| p.replace('@', c)))
        .collect();
    let totals = assert_nothing_hidden(SETUP, scripts).await;
    assert!(
        totals.ran_payload * 5 > totals.scripts,
        "only {} of {} scripts ran the payload",
        totals.ran_payload,
        totals.scripts
    );
}

/// Ways to quote text that holds a command, inside and outside of words.
const SPELLINGS: &[&str] = &[
    "@",
    "\"@\"",
    "'@'",
    "$'@'",
    "$\"@\"",
    "\\@",
    "\\\\@",
    "\\\"@\\\"",
    "'$'\\'@''",
    "\"'\"@\"'\"",
    "a'b\"'@'\"c'",
    "\\'@\\'",
    "&@\\&",
    "~@",
    "\\}@",
    "\"\\\"@\"",
    "$'\\x27'@$'\\x27'",
    "\"\"@",
];

/// Expansions with an operand, which may hold the next one.
const OPERATORS: &[&str] = &[
    "${u:-@}",
    "${u-@}",
    "${u:=@}",
    "${u:?@}",
    "${s:+@}",
    "${s+@}",
    "${s#@}",
    "${s##@}",
    "${s%@}",
    "${s%%@}",
    "${s/@/z}",
    "${s//@}",
    "${s/#@/z}",
    "${s/%@/z}",
    "${s/b/@}",
    "${s//b/@}",
    "${s^@}",
    "${s^^@}",
    "${s,@}",
    "${s,,@}",
    "${a[0]#@}",
    "${a[@@]/b/@}",
    "${m[k]:-@}",
    "${m[@]}",
    "${a[@]}",
    "${@@/@/b}",
    "${1:-@}",
    "${!r:-@}",
    "${s:@}",
    "${s:0:@}",
    "$((@))",
    "$((a[@]))",
    "$((1 + @))",
    "$(echo @)",
    "`echo @`",
    "{a,@}",
    "<(echo @)",
    "@",
];

/// Commands that hand a word on to another command or to a variable that the
/// shell expands later. `@` is the word.
const CARRYING: &[&str] = &[
    "eval @",
    "eval \"echo @\"",
    "command eval @",
    "env A=@ bash -c 'echo $A'",
    "env PS4=@ bash -xc :",
    "set -x; env PS4=@ true",
    "export PS4=@; set -x; :",
    "printf -v PS4 %s @; set -x; :",
    "read -r PS4 <<< @; set -x; :",
    "echo PS4=@ > .env; dotenv -o; set -x; :",
    "declare -n q=PS4; q=@; set -x; :",
    "for PS4 in @; do set -x; :; done",
    "f() { local PS4=@; set -x; :; }; f",
    ": \"${PS4:=x}\" \"${PS4/x/@}\"; set -x; :",
    "bash -c \"$(printf %s @)\"",
    "echo @ | bash",
    "bash <<< @",
    "source <(echo @)",
    "trap -- @ EXIT",
    "alias q=@\nq",
    "xargs -I % bash -c % <<< @",
    "unset n; n=@; : $((n))",
    "PROMPT_COMMAND=@",
    "v=(@); \"${v[@@]}\"",
    "set -- @; \"$@@\"",
    "p=@; echo ${p@@P}",
    "f() { @; }; f",
    "if false; then :; else @; fi",
    "( @ )",
    "{ @; }",
    "! @",
    "time @",
    ": | @",
    "nice @",
    "timeout 5 @",
];

/// xorshift64*: the same seed draws the same scripts everywhere.
struct Draw(u64);

impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }

    fn of(&mut self, items: &[&'static str]) -> &'static str {
        items[self.below(items.len())]
    }

    /// Put `inner` in the place that `outer` leaves for it.
    fn put(outer: &str, inner: &str) -> String {
        outer
            .replace("@@", "\u{1}")
            .replace('@', inner)
            .replace('\u{1}', "@")
    }

    /// A command, one to four expansions deep, in a place that takes a word.
    fn script(&mut self) -> String {
        let mut word = self.of(CARRIERS).to_string();
        for _ in 0..1 + self.below(3) {
            word = Self::put(self.of(SPELLINGS), &word);
            word = Self::put(self.of(OPERATORS), &word);
        }
        word = Self::put(self.of(SPELLINGS), &word);
        let mut script = match self.below(3) {
            0 => Self::put(self.of(CARRYING), &word),
            // Positions write `@` for the word only.
            _ => self.of(POSITIONS).replace('@', &word),
        };
        if self.below(4) == 0 {
            script = Self::put(self.of(CARRYING), &quoted(&script));
        }
        script
    }
}

/// The lists above combine one thing with one other. Holes have been found
/// where three met: a quote, inside an operand, inside an assignment.
///
/// `BASHKIT_ANALYSIS_DRAWS=200000 BASHKIT_ANALYSIS_SEED=7` searches further.
#[tokio::test(flavor = "multi_thread")]
async fn drawn_scripts_hide_nothing() {
    let setting = |name: &str, default: u64| {
        let value = std::env::var(name).ok();
        value
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let mut draw = Draw(setting("BASHKIT_ANALYSIS_SEED", 1).max(1));
    let scripts = (0..setting("BASHKIT_ANALYSIS_DRAWS", 3000))
        .map(|_| draw.script())
        .collect();
    let totals = assert_nothing_hidden(SETUP, scripts).await;
    assert!(
        totals.ran_payload * 5 > totals.scripts,
        "only {} of {} scripts ran the payload",
        totals.ran_payload,
        totals.scripts
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn spec_scripts_hide_nothing() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spec_cases/bash");
    let scripts: BTreeSet<String> = load_spec_tests(&dir)
        .into_values()
        .flatten()
        .filter(|t| !t.skip)
        .map(|t| t.script)
        .collect();
    let totals = assert_nothing_hidden("", scripts).await;
    assert!(totals.scripts > 5000, "spec cases not found");
    // Calling everything opaque would pass too, and make `analyze()` useless.
    assert!(
        totals.transparent * 2 > totals.scripts,
        "only {} of {} spec scripts are transparent",
        totals.transparent,
        totals.scripts
    );
}

/// Builtins run commands only through an `ExecutionPlan`. Each file that
/// returns one needs a case in `Walker::inspect_command` (`analysis.rs`) and
/// in `RUNNERS` above; then list it here.
#[test]
fn every_command_runner_is_known_to_analysis() {
    fn scan(dir: &Path, root: &Path, found: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).expect("source dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                scan(&path, root, found);
            } else if path.extension().is_some_and(|e| e == "rs")
                && std::fs::read_to_string(&path)
                    .expect("source file")
                    .contains("async fn execution_plan(")
            {
                let name = path.strip_prefix(root).expect("under root");
                found.insert(name.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/builtins");
    let mut found = BTreeSet::new();
    scan(&root, &root, &mut found);
    let known: BTreeSet<String> = [
        "awk/mod.rs",
        "environ.rs",
        "find/mod.rs",
        "make/mod.rs",
        "man.rs",
        // The trait default and its forwarding wrapper.
        "mod.rs",
        // `xargs` and `watch`.
        "pipeline.rs",
        // `nohup`, `nice`, `flock`, `sudo`, `busybox`, `stdbuf`.
        "sysextra.rs",
        "timeout.rs",
    ]
    .map(String::from)
    .into();
    assert_eq!(
        found, known,
        "teach `analyze()` about the new command runner"
    );
}
