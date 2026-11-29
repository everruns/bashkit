//! Host initialization and user code are separate modules in one fresh VM.
//! Compiler directives and source locations belong to each module independently.

#![cfg(feature = "python")]

use bashkit::{
    Bash, ExtFunctionResult, MontyObject, Python, PythonExternalFnHandler, PythonLimits,
};
use std::sync::Arc;
use std::time::Duration;

fn with_prelude(prelude: &str) -> Bash {
    let handler: PythonExternalFnHandler =
        Arc::new(|_, _, _| Box::pin(async { ExtFunctionResult::Return(MontyObject::int(42)) }));
    with_config(prelude, PythonLimits::default(), handler)
}

fn with_config(prelude: &str, limits: PythonLimits, handler: PythonExternalFnHandler) -> Bash {
    let mut builder = Bash::builder().env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1");
    for name in ["python", "python3"] {
        let python = Python::with_limits(limits.clone()).with_external_handler_and_prelude(
            vec!["answer".into()],
            handler.clone(),
            prelude.into(),
        );
        builder = builder.builtin(name, Box::new(python));
    }
    builder.build()
}

#[tokio::test]
async fn future_imports_keep_their_semantics_with_a_prelude() {
    let code = "# leading comment\n\"\"\"module docstring\"\"\"\nfrom __future__ import annotations\nfrom __future__ import division\ndef f(x: int):\n    return tools.call()\nprint(f.__annotations__['x'])\nprint(f(1))";
    let prelude = "class Tools:\n    def call(self):\n        return answer()\ntools = Tools()";
    for name in ["python", "python3"] {
        for script in [
            format!("{name} - <<'PY'\n{code}\nPY"),
            format!("{name} <<'PY'\n{code}\nPY"),
            format!("{name} -c '{}'", code.replace('\'', "'\"'\"'")),
            format!("cat > /tmp/code.py <<'PY'\n{code}\nPY\n{name} /tmp/code.py"),
        ] {
            let result = with_prelude(prelude).exec(&script).await.unwrap();
            assert_eq!(result.exit_code, 0, "{}", result.stderr);
            assert_eq!(result.stdout, "int\n42\n");
        }
    }
}

#[tokio::test]
async fn script_and_prelude_tracebacks_keep_their_source_locations() {
    let code = "x = 1\nboom()";
    let prelude = "def boom():\n    raise ValueError('inside')";
    for (script, filename) in [
        (format!("python3 - <<'PY'\n{code}\nPY"), "<stdin>"),
        (format!("python3 -c '{code}'"), "<string>"),
        (
            format!("cat > /tmp/code.py <<'PY'\n{code}\nPY\npython3 /tmp/code.py"),
            "/tmp/code.py",
        ),
    ] {
        let result = with_prelude(prelude).exec(&script).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(
            result
                .stderr
                .contains(&format!("File \"{filename}\", line 2")),
            "{}",
            result.stderr
        );
        assert!(
            result.stderr.contains("File \"<bashkit prelude>\", line 2"),
            "{}",
            result.stderr
        );
    }
}

#[tokio::test]
async fn a_script_named_like_the_prelude_keeps_both_sources() {
    let result = with_prelude("def boom():\n    raise ValueError('inside')")
        .exec("cat > '<bashkit prelude>' <<'PY'\nx = 1\nboom()\nPY\npython3 '<bashkit prelude>'")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 1);
    for expected in [
        "File \"<bashkit prelude>\", line 2",
        "File \"<bashkit prelude: initialization>\", line 2",
        "raise ValueError('inside')",
        "boom()",
    ] {
        assert!(result.stderr.contains(expected), "{}", result.stderr);
    }
}

#[tokio::test]
async fn a_future_import_after_user_statements_is_still_invalid() {
    let result = with_prelude("x = 1")
        .exec("python3 -c 'print(1)\nfrom __future__ import annotations'")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 1);
    assert_eq!(result.stdout, "");
    assert!(
        result.stderr.contains("File \"<string>\", line 2"),
        "{}",
        result.stderr
    );
    assert!(
        result
            .stderr
            .contains("from __future__ imports must occur at the beginning")
    );
}

#[tokio::test]
async fn nested_exec_keeps_its_own_lines_under_c() {
    let code = "x = 1\ny = 2\nz = 3\nexec(\"a = 1\\nraise ValueError('inner')\")";
    let result = with_prelude("a = 1\nb = 2\nc = 3")
        .exec(&format!("python3 -c '{}'", code.replace('\'', "'\"'\"'")))
        .await
        .unwrap();
    assert_eq!(result.exit_code, 1);
    for expected in [
        "File \"<string>\", line 4",
        "File \"<string>\", line 2",
        "ValueError: inner",
    ] {
        assert!(result.stderr.contains(expected), "{}", result.stderr);
    }
    assert!(!result.stderr.contains("<bashkit prelude>"));
}

#[tokio::test]
async fn future_directives_do_not_leak_between_modules_or_invocations() {
    let mut bash =
        with_prelude("from __future__ import annotations\ndef before(x: int):\n    pass");
    let result = bash.exec("python3 - <<'PY'\ndef after(x: int):\n    pass\nprint(before.__annotations__['x'] == 'int')\nprint(after.__annotations__['x'] is int)\nPY").await.unwrap();
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(result.stdout, "True\nTrue\n");

    let result = bash
        .exec("python3 -c 'from __future__ import annotations\nx = 1'\npython3 -c 'print(x)'")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 1);
    assert!(result.stderr.contains("NameError"));
}

#[tokio::test]
async fn prelude_failure_does_not_run_the_script() {
    for prelude in ["print('before'); raise ValueError('stop')", "if:"] {
        let result = with_prelude(prelude)
            .exec("python3 -c 'print(\"user\")'")
            .await
            .unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(!result.stdout.contains("user"));
        assert!(
            result.stderr.contains("File \"<bashkit prelude>\", line 1"),
            "{}",
            result.stderr
        );
    }
}

#[tokio::test]
async fn prelude_and_script_share_the_host_call_deadline() {
    let handler: PythonExternalFnHandler = Arc::new(|_, _, _| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            ExtFunctionResult::Return(MontyObject::none())
        })
    });
    let result = with_config(
        "answer()",
        PythonLimits::default().max_duration(Duration::from_millis(250)),
        handler,
    )
    .exec("python3 -c 'answer(); print(\"finished\")'")
    .await
    .unwrap();
    assert_ne!(result.exit_code, 0);
    assert!(!result.stdout.contains("finished"));
}

#[tokio::test]
async fn prelude_and_script_share_memory_and_print_budgets() {
    let handler: PythonExternalFnHandler =
        Arc::new(|_, _, _| Box::pin(async { ExtFunctionResult::Return(MontyObject::none()) }));
    let limits = PythonLimits::default().max_memory(4 * 1024 * 1024);
    for (prelude, script, prefix) in [
        (
            "held = 'a' * 2400000",
            "print(len(held)); extra = 'b' * 2400000; print(len(extra))",
            "2400000\n",
        ),
        ("print('a' * 1200000)", "print('b' * 2400000)", "aaa"),
    ] {
        let result = with_config(prelude, limits.clone(), handler.clone())
            .exec(&format!("python3 - <<'PY'\n{script}\nPY"))
            .await
            .unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("MemoryError"), "{}", result.stderr);
        assert!(
            result.stdout.starts_with(prefix),
            "the user module must be reached"
        );
    }
}
