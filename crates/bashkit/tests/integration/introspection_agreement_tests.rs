//! Introspection agrees with dispatch (#3162).
//!
//! `type`, `command -v/-V`, `which`, `hash` and `compgen -c` must answer from
//! the same registries the interpreter dispatches through. The sweep below
//! asks every introspector about every kind of command a host can create
//! (host registry, host registry shadowing a tool, builder custom builtin)
//! plus the shell's own kinds for control (special builtin, tool, function,
//! keyword, missing name), and checks two invariants:
//!
//! 1. A name the shell runs is found by every introspector (bash: `which`
//!    skips shell builtins and functions, since it is a program).
//! 2. `type -t NAME` names the same kind that `command -V NAME` describes,
//!    and that kind is what dispatch actually runs.

use async_trait::async_trait;
use bashkit::{Bash, Builtin, BuiltinContext, BuiltinRegistry, ExecResult};
use std::sync::Arc;

struct Marker(&'static str);

#[async_trait]
impl Builtin for Marker {
    async fn execute(&self, _ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        Ok(ExecResult::ok(format!("{}\n", self.0)))
    }
}

/// What dispatch runs for a name, as `type -t` spells it ("" = nothing).
struct Case {
    name: &'static str,
    kind: &'static str,
    /// Whether external `which` finds it (files only, plus the bare-name
    /// answer bashkit gives for a registered non-bash builtin).
    which_finds: bool,
}

const CASES: &[Case] = &[
    // add_command / add_builtin / custom_builtins in the bindings.
    Case {
        name: "hostcmd",
        kind: "builtin",
        which_finds: true,
    },
    // A host command that shadows a tool: dispatch runs the host one.
    Case {
        name: "cat",
        kind: "builtin",
        which_finds: true,
    },
    // Rust builder `.builtin(...)`: a tool like `seq`, with a file the root
    // filesystem provides under /usr/bin.
    Case {
        name: "custcmd",
        kind: "file",
        which_finds: true,
    },
    Case {
        name: "cd",
        kind: "builtin",
        which_finds: false,
    },
    Case {
        name: "seq",
        kind: "file",
        which_finds: true,
    },
    Case {
        name: "fn1",
        kind: "function",
        which_finds: false,
    },
    Case {
        name: "if",
        kind: "keyword",
        which_finds: false,
    },
    Case {
        name: "nosuchcmd",
        kind: "",
        which_finds: false,
    },
];

fn shell() -> Bash {
    let registry = BuiltinRegistry::new();
    registry.insert("hostcmd", Arc::new(Marker("host")));
    registry.insert("cat", Arc::new(Marker("host-cat")));
    Bash::builder()
        .builtin_registry(registry)
        .builtin("custcmd", Box::new(Marker("custom")))
        .build()
}

async fn run(bash: &mut Bash, script: &str) -> ExecResult {
    bash.exec(&format!("fn1() {{ :; }}\n{script}"))
        .await
        .unwrap()
}

#[tokio::test]
async fn every_introspector_finds_what_the_shell_runs() {
    let mut bash = shell();
    let mut failures = Vec::new();
    for case in CASES {
        let n = case.name;
        let runnable = !case.kind.is_empty();
        let expect = |script: String, want_ok: bool| (script, want_ok);
        let checks = [
            expect(format!("type {n}"), runnable),
            expect(format!("type -t {n}"), runnable),
            expect(format!("type -a {n}"), runnable),
            expect(format!("command -v {n}"), runnable),
            expect(format!("command -V {n}"), runnable),
            expect(format!("which {n}"), case.which_finds),
            // bash: `hash NAME` succeeds for anything but a missing command.
            expect(format!("hash {n}"), runnable),
            expect(format!("compgen -c {n} | grep -qx {n}"), runnable),
        ];
        for (script, want_ok) in checks {
            if case.kind == "keyword" && script.starts_with("hash") {
                continue; // bash: `hash if` is "not found"; not a dispatch kind.
            }
            if case.kind.is_empty() && script.starts_with("compgen") {
                continue;
            }
            let r = run(&mut bash, &script).await;
            if (r.exit_code == 0) != want_ok {
                failures.push(format!(
                    "{script}: status {} (want {}), out={:?} err={:?}",
                    r.exit_code,
                    if want_ok { "0" } else { "non-zero" },
                    r.stdout,
                    r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test]
async fn type_and_command_v_name_the_kind_dispatch_runs() {
    let mut bash = shell();
    for case in CASES {
        let n = case.name;
        let t = run(&mut bash, &format!("type -t {n}")).await;
        assert_eq!(t.stdout.trim(), case.kind, "type -t {n}");

        let v = run(&mut bash, &format!("command -V {n}")).await;
        let described = match case.kind {
            "builtin" => format!("{n} is a shell builtin"),
            "function" => format!("{n} is a function"),
            "keyword" => format!("{n} is a shell keyword"),
            "file" => format!("{n} is /usr/bin/{n}"),
            _ => String::new(),
        };
        assert_eq!(
            v.stdout.lines().next().unwrap_or(""),
            described,
            "command -V {n}"
        );

        let first = run(&mut bash, &format!("type {n}")).await;
        assert_eq!(
            first.stdout.lines().next().unwrap_or(""),
            described,
            "type {n}"
        );
    }
}

#[tokio::test]
async fn host_command_shadowing_a_tool_is_what_runs_and_what_type_reports() {
    let mut bash = shell();
    let r = run(&mut bash, "cat; type -t cat; command -v cat").await;
    assert_eq!(r.stdout, "host-cat\nbuiltin\ncat\n");
}

#[tokio::test]
async fn availability_probe_works_for_a_host_command() {
    // The idiom from the issue: scripts probe with `type` before calling.
    let mut bash = shell();
    let r = run(
        &mut bash,
        "type hostcmd >/dev/null 2>&1 && echo available || echo MISSING\n\
         command -v hostcmd >/dev/null && hostcmd",
    )
    .await;
    assert_eq!(r.stdout, "available\nhost\n");
}

#[tokio::test]
async fn removing_a_host_command_removes_it_from_introspection() {
    let registry = BuiltinRegistry::new();
    registry.insert("gone", Arc::new(Marker("x")));
    let mut bash = Bash::builder().builtin_registry(registry.clone()).build();
    assert_eq!(bash.exec("type -t gone").await.unwrap().stdout, "builtin\n");
    registry.remove("gone");
    let r = bash.exec("type -t gone; echo $?").await.unwrap();
    assert_eq!(r.stdout, "1\n");
}
