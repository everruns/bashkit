//! Commands that cross the C interface of `bashkit::interop::command`. Both
//! sides are this binary here; the Python and Node packages test it with two.
#![cfg(all(feature = "interop", feature = "http_client"))]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bashkit::interop::command::{
    BASHKIT_COMMAND_ABI_VERSION_V1, CommandInfo, ImportedCommand, export_command, import_command,
};
use bashkit::{
    Bash, BashBuilder, Command, CommandContext, CommandStatus, Error, ExecutionBudget,
    ExecutionLimits, HttpMethod, HttpResponse, HttpTransport, HttpTransportError,
    HttpTransportRequest, NetworkAllowlist, Result, SubCommand, async_trait,
};
use std::path::Path;

/// One command that does what its first argument says.
#[derive(Default)]
struct Probe {
    dropped: Arc<AtomicUsize>,
}

struct CountDrop(Arc<AtomicUsize>);
impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Command for Probe {
    fn llm_hint(&self) -> Option<&'static str> {
        Some("probe: test command")
    }

    fn runs_commands(&self, args: &[String]) -> bool {
        matches!(args.first().map(String::as_str), Some("run" | "capture"))
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
        let arg = |i: usize| ctx.args.get(i).map(String::as_str).unwrap_or_default();
        match arg(0) {
            "context" => {
                let text = format!(
                    "{} {:?} {} {}\n",
                    ctx.name,
                    &ctx.args[1..],
                    ctx.env.get("PROBE").map(String::as_str).unwrap_or("-"),
                    ctx.cwd.display()
                );
                ctx.stdout.write_all(text.as_bytes()).await?;
            }
            "clock" => {
                let time = match ctx.now().duration_since(UNIX_EPOCH) {
                    Ok(after) => after.as_millis() as i128,
                    Err(before) => -(before.duration().as_millis() as i128),
                };
                let text = format!("{time} {}\n", ctx.home().unwrap_or("-"));
                ctx.stdout.write_all(text.as_bytes()).await?;
            }
            "collect" => {
                let bytes = ctx.stdin.read_to_end().await?;
                ctx.stdout
                    .write_all(bytes.len().to_string().as_bytes())
                    .await?;
            }
            "cat" => {
                while let Some(chunk) = ctx.stdin.read_chunk().await? {
                    ctx.stdout.write_all(&chunk).await?;
                }
            }
            "copy" => {
                let bytes = ctx.fs.read_file(Path::new(arg(1))).await?;
                ctx.fs.write_file(Path::new(arg(2)), &bytes).await?;
            }
            "fail" => {
                ctx.stderr.write_all(b"no luck\n").await?;
                return Ok(CommandStatus::with_code(7));
            }
            "yes" => loop {
                ctx.stdout.write_all(b"y\n").await?;
            },
            "sleep" => {
                let _count = CountDrop(self.dropped.clone());
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            "deadline" => {
                let left = ctx.remaining_deadline().map(|left| left.as_secs() < 100);
                ctx.stdout
                    .write_all(format!("{left:?}\n").as_bytes())
                    .await?;
            }
            // `run|capture NAME ARGS`: with its own input, in /tmp.
            how @ ("run" | "capture") => {
                let shell = ctx.shell().expect("a shell");
                let mut stdin = Vec::new();
                while let Some(chunk) = ctx.stdin.read_chunk().await? {
                    stdin.extend(chunk);
                }
                let command = SubCommand {
                    name: arg(1).to_string(),
                    args: ctx.args[2..].to_vec(),
                    stdin: Some(stdin.into()),
                    assignments: vec![("GIVEN".into(), "x y".into())],
                };
                ctx.stdout.write_all(b"<").await?;
                let done = match how {
                    "run" => shell.run(command, Some("/tmp".into())).await?,
                    _ => shell.capture(command, Some("/tmp".into())).await?,
                };
                if how == "capture" {
                    ctx.stderr.write_all(done.stderr.as_bytes()).await?;
                    ctx.stdout.write_all(done.stdout.as_bytes()).await?;
                }
                ctx.stdout.write_all(b">").await?;
                return Ok(CommandStatus::with_code(done.exit_code));
            }
            "alone" => {
                let text = format!("{}\n", ctx.shell().is_none());
                ctx.stdout.write_all(text.as_bytes()).await?;
            }
            // Counts work, memory or input as its own.
            "use" => {
                let budget = ctx.execution_extension::<ExecutionBudget>().unwrap();
                let budget = budget.try_with(Clone::clone).unwrap();
                let amount: u64 = arg(2).parse().unwrap();
                match arg(1) {
                    "work" => budget.consume_work(amount)?,
                    "input" => budget.consume_input(amount as usize)?,
                    // Held over a report.
                    _ => {
                        let _held = budget.lease_bytes(amount as usize)?;
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
            // Never gives way, and only asks its budget.
            "spin" => {
                let _count = CountDrop(self.dropped.clone());
                let budget = ctx.execution_extension::<ExecutionBudget>().unwrap();
                let budget = budget.try_with(Clone::clone).unwrap();
                loop {
                    budget.check()?;
                    std::thread::yield_now();
                }
            }
            "panic" => panic!("secret detail"),
            "http" => {
                let Some(http) = &ctx.http_client else {
                    ctx.stderr.write_all(b"no network\n").await?;
                    return Ok(CommandStatus::with_code(1));
                };
                let method = HttpMethod::from_name(arg(1)).unwrap();
                let headers = [("x-probe".to_string(), "1".to_string())];
                let body = (!arg(3).is_empty()).then(|| arg(3).as_bytes());
                match http
                    .request_with_timeout(method, arg(2), body, &headers, Some(5))
                    .await
                {
                    Ok(response) => {
                        let head = format!("{} {:?}\n", response.status, response.headers);
                        ctx.stdout.write_all(head.as_bytes()).await?;
                        ctx.stdout.write_all(&response.body).await?;
                    }
                    Err(error) => {
                        ctx.stderr
                            .write_all(format!("{error}\n").as_bytes())
                            .await?;
                        return Ok(CommandStatus::with_code(1));
                    }
                }
            }
            // Work left behind must not reach the shell later.
            "leave" => {
                let (fs, stdout) = (ctx.fs.clone(), ctx.stdout.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let _ = fs.write_file(Path::new("/tmp/late"), b"late").await;
                    let _ = stdout.write_all(b"late\n").await;
                });
            }
            other => return Err(Error::Execution(format!("unknown: {other}"))),
        }
        Ok(CommandStatus::success())
    }
}

fn import(command: impl Command + 'static) -> ImportedCommand {
    let info = CommandInfo::new("probe", "1.2.3");
    let exported = export_command(info, command);
    // SAFETY: made by `export_command` and still held.
    unsafe { import_command(&exported.handle) }.unwrap()
}

fn shell() -> BashBuilder {
    Bash::builder().command("probe", import(Probe::default()))
}

async fn run(bash: &mut Bash, script: &str) -> bashkit::ExecResult {
    bash.exec(script).await.unwrap()
}

#[tokio::test]
async fn describes_itself() {
    let info = import(Probe::default()).info().clone();
    assert_eq!(info.name, "probe");
    assert_eq!(info.version, "1.2.3");
    assert_eq!(info.hint.as_deref(), Some("probe: test command"));
}

#[tokio::test]
async fn gets_the_shell_context() {
    let mut bash = shell().build();
    let out = run(
        &mut bash,
        "mkdir -p /w; cd /w; PROBE='a b' probe context 'x y' \"\" é",
    )
    .await;
    assert_eq!(out.stdout, "probe [\"x y\", \"\", \"é\"] a b /w\n");
}

#[tokio::test]
async fn sees_the_clock_and_home_of_the_script() {
    for epoch in [1_700_000_000, 0, -5] {
        let mut bash = shell().fixed_epoch(epoch).build();
        let out = run(&mut bash, "HOME=/h; probe clock; unset HOME; probe clock").await;
        let ms = epoch * 1000;
        assert_eq!(out.stdout, format!("{ms} /h\n{ms} -\n"));
    }
}

#[tokio::test]
async fn streams_binary_input_and_output() {
    let mut bash = shell().build();
    let out = run(
        &mut bash,
        r"head -c 300000 /dev/zero | tr '\0' x | probe cat | wc -c
          printf 'a\xff\x00b' | probe cat | od -An -tx1
          seq 3 | while read -r n; do echo $n; done | probe cat
          probe cat < /dev/null; echo end",
    )
    .await;
    assert_eq!(out.stdout, "300000\n 61 ff 00 62\n1\n2\n3\nend\n");
}

#[tokio::test]
async fn uses_the_shell_files() {
    let mut bash = shell().build();
    let out = run(
        &mut bash,
        "echo hi > /tmp/a; probe copy /tmp/a /tmp/b; cat /tmp/b; probe copy /none /tmp/b; echo $?",
    )
    .await;
    assert_eq!(out.stdout, "hi\n1\n", "{}", out.stderr);
}

#[tokio::test]
async fn reports_status_and_redirects() {
    let mut bash = shell().build();
    let out = run(
        &mut bash,
        "probe fail 2>/tmp/e; echo $?; cat /tmp/e; x=$(probe context); echo \"[$x]\"",
    )
    .await;
    assert_eq!(out.stdout, "7\nno luck\n[probe [] - /home/user]\n");
    assert_eq!(out.stderr, "");
}

#[tokio::test]
async fn stops_when_the_reader_leaves() {
    let mut bash = shell().build();
    let out = run(&mut bash, "probe yes | head -n 2; echo ${PIPESTATUS[0]}").await;
    assert_eq!(out.stdout, "y\ny\n141\n");
}

#[tokio::test]
async fn timeout_ends_the_command() {
    let probe = Probe::default();
    let dropped = probe.dropped.clone();
    let mut bash = Bash::builder()
        .command("probe", import(probe))
        .limits(ExecutionLimits::new().timeout(Duration::from_millis(300)))
        .build();
    let start = Instant::now();
    let result = bash.exec("probe sleep").await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(result.map_or(true, |out| out.exit_code == 124));
    let start = Instant::now();
    while dropped.load(Ordering::SeqCst) == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "still running");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn knows_the_deadline() {
    let mut bash = shell()
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(20)))
        .build();
    let out = run(&mut bash, "probe deadline").await;
    assert_eq!(out.stdout, "Some(true)\n");
}

#[tokio::test]
async fn a_panic_is_a_plain_failure() {
    let mut bash = shell().build();
    let text = match bash.exec("probe panic").await {
        Ok(out) => {
            assert_ne!(out.exit_code, 0);
            out.stderr.to_string()
        }
        Err(error) => error.to_string(),
    };
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(run(&mut bash, "probe context").await.exit_code, 0);
}

#[tokio::test]
async fn remote_collection_charges_reads_once_and_bounds_storage() {
    let mut bash = shell()
        .limits(ExecutionLimits::new().max_aggregate_input_bytes(100_000))
        .build();
    let out = run(&mut bash, "seq 12000 | probe collect").await;
    assert_eq!(out.stdout, "60894");

    let mut bash = shell()
        .limits(ExecutionLimits::new().max_live_intermediate_bytes(100_000))
        .build();
    let result = bash.exec("seq 30000 | probe collect").await;
    assert!(matches!(result, Err(Error::ResourceLimit(_))), "{result:?}");
    assert_eq!(run(&mut bash, "echo ok | probe collect").await.stdout, "3");
}

#[tokio::test]
async fn limits_of_the_shell_apply() {
    let limits = ExecutionLimits {
        max_aggregate_input_bytes: 100_000,
        ..ExecutionLimits::new()
    };
    let mut bash = shell().limits(limits).build();
    let result = bash
        .exec("head -c 60000 /dev/zero > /tmp/z; probe cat < /tmp/z > /tmp/y; probe cat < /tmp/z > /tmp/y")
        .await;
    assert!(matches!(result, Err(Error::ResourceLimit(_))), "{result:?}");
}

/// What the add-on counts itself adds up in the shell over several calls, and
/// breaks the same limits.
#[tokio::test]
async fn the_commands_own_use_counts() {
    let limits = || ExecutionLimits {
        max_work_units: 100_000,
        max_aggregate_input_bytes: 100_000,
        max_live_intermediate_bytes: 1_000_000,
        ..ExecutionLimits::new()
    };
    let cases = [
        ("probe use work 60000; echo $?", true),
        ("probe use work 60000; probe use work 60000", false),
        ("probe use work 200000", false),
        ("probe use input 60000; echo $?", true),
        ("probe use input 60000; probe use input 60000", false),
        (
            "probe use live 600000; probe use live 600000; echo $?",
            true,
        ),
        ("probe use live 2000000", false),
        // Both at once.
        ("probe use live 600000 | probe use live 600000", false),
    ];
    for (script, fits) in cases {
        let mut bash = shell().limits(limits()).build();
        match bash.exec(script).await {
            Ok(out) => assert!(fits && out.stdout == "0\n", "{script}: {out:?}"),
            Err(error) => assert!(
                !fits && matches!(error, Error::ResourceLimit(_)),
                "{script}: {error:?}"
            ),
        }
    }
}

#[tokio::test]
async fn timeout_ends_a_command_that_only_computes() {
    let probe = Probe::default();
    let dropped = probe.dropped.clone();
    let mut bash = Bash::builder().command("probe", import(probe)).build();
    let start = Instant::now();
    let out = run(&mut bash, "timeout 0.3 probe spin; echo $?").await;
    assert_eq!(out.stdout, "124\n");
    while dropped.load(Ordering::SeqCst) == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "still running");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The same for a command that is linked in and one from another binary.
#[tokio::test]
async fn runs_commands_of_the_shell() {
    let cases = [
        ("probe run echo hi", "<hi\n>", "", 0),
        ("probe capture echo hi", "<hi\n>", "", 0),
        ("probe alone", "true\n", "", 0),
        // Functions, variables, directory and input.
        (
            "f() { cat; echo \"$1 $GIVEN $PWD\"; v=set; return 3; }; echo in | probe run f 'a b'; echo $? $PWD",
            "<in\na b x y /tmp\n>3 /home/user\n",
            "",
            0,
        ),
        ("f() { v=set; }; probe run f; echo $v", "<>set\n", "", 0),
        ("probe run nosuch 2>/dev/null", "<>", "", 127),
        (
            "x=$(probe run echo a; probe capture echo b); echo \"$x\"",
            "<a\n><b\n>\n",
            "",
            0,
        ),
        ("probe run echo a > /tmp/o; cat /tmp/o", "<a\n>", "", 0),
        ("probe run echo a | tr a b", "<b\n>", "", 0),
        (
            "f() { echo e >&2; }; probe run f; probe capture f",
            "<><>",
            "e\ne\n",
            0,
        ),
        // One in another.
        ("probe run probe capture echo a", "<<a\n>>", "", 0),
        (
            "probe run yes | head -n 1; echo ${PIPESTATUS[0]}",
            "<y\n141\n",
            "",
            0,
        ),
    ];
    for (script, stdout, stderr, code) in cases {
        let linked = Bash::builder().command("probe", Probe::default());
        for (way, builder) in [("linked", linked), ("imported", shell())] {
            let out = run(&mut builder.build(), script).await;
            assert_eq!(
                (&*out.stdout, &*out.stderr, out.exit_code),
                (stdout, stderr, code),
                "{way}: {script}"
            );
        }
    }
}

#[tokio::test]
async fn commands_that_run_themselves_end_at_a_limit() {
    let script = "f() { probe run f < /dev/null; }; f";
    let out = shell().build().exec(script).await;
    assert!(out.map_or(true, |out| out.exit_code != 0));
}

#[tokio::test]
async fn timeout_ends_what_a_command_started() {
    let start = Instant::now();
    let out = run(
        &mut shell().build(),
        "timeout 0.3 probe run sleep 60; echo $?",
    )
    .await;
    assert_eq!(out.stdout, "<124\n");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn work_left_behind_cannot_reach_the_shell() {
    let mut bash = shell().build();
    run(&mut bash, "probe leave").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let out = run(&mut bash, "test -e /tmp/late; echo $?").await;
    assert_eq!(out.stdout, "1\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_many_at_once() {
    let command = import(Probe::default());
    let runs = (0..16).map(|i| {
        let command = command.clone();
        tokio::spawn(async move {
            let mut bash = Bash::builder().command("probe", command).build();
            let script = format!("seq {i}00 | probe cat | probe cat | wc -l");
            (i * 100, run(&mut bash, &script).await.stdout.to_string())
        })
    });
    for run in runs {
        let (count, out) = run.await.unwrap();
        assert_eq!(out.trim(), count.to_string());
    }
}

/// Answers every request and keeps what it was sent.
#[derive(Default)]
struct Wire {
    seen: Mutex<Vec<HttpTransportRequest>>,
    hang: AtomicBool,
}

#[async_trait]
impl HttpTransport for Wire {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> std::result::Result<HttpResponse, HttpTransportError> {
        self.seen.lock().unwrap().push(request);
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(HttpResponse {
            status: 201,
            headers: vec![("x-a".into(), "b".into())],
            body: b"body\xff\n".to_vec(),
        })
    }
}

#[tokio::test]
async fn requests_go_through_the_shell_client() {
    let wire = Arc::new(Wire::default());
    let mut bash = shell()
        .network(
            NetworkAllowlist::new()
                .allow("https://ok.example.com")
                .block_private_ips(false),
        )
        .http_transport(wire.clone())
        .credential(
            "https://ok.example.com",
            bashkit::Credential::bearer("secret-token"),
        )
        .build();
    let out = run(
        &mut bash,
        "probe http POST https://ok.example.com/x data | od -An -c | tail -n 1; \
         probe http GET https://other.example.com/",
    )
    .await;
    assert!(out.stdout.contains("377"), "{}", out.stdout);
    assert!(out.stderr.contains("access denied"), "{}", out.stderr);
    assert!(!out.stdout.contains("secret-token") && !out.stderr.contains("secret-token"));
    let seen = wire.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the second host is not on the allowlist");
    assert_eq!(seen[0].method.as_str(), "POST");
    assert_eq!(seen[0].body.as_deref(), Some(&b"data"[..]));
    assert_eq!(seen[0].timeout, Duration::from_secs(5));
    let header = |name: &str| {
        seen[0]
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("x-probe"), Some("1"));
    assert_eq!(header("authorization"), Some("Bearer secret-token"));
}

#[tokio::test]
async fn no_network_without_an_allowlist() {
    let mut bash = shell().build();
    let out = run(&mut bash, "probe http GET https://example.com/").await;
    assert_eq!(out.stderr, "no network\n");
}

#[tokio::test]
async fn timeout_ends_a_request() {
    let wire = Arc::new(Wire::default());
    wire.hang.store(true, Ordering::SeqCst);
    let mut bash = shell()
        .network(NetworkAllowlist::allow_all().block_private_ips(false))
        .http_transport(wire)
        .limits(ExecutionLimits::new().timeout(Duration::from_millis(300)))
        .build();
    let start = Instant::now();
    let _ = bash.exec("probe http GET https://example.com/").await;
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn rejects_handles_it_cannot_use() {
    let good = export_command(CommandInfo::new("probe", "1"), Probe::default());
    let reject = |change: &dyn Fn(&mut bashkit::interop::command::BashkitCommandAbiHandleV1)| {
        let mut handle = good.handle;
        change(&mut handle);
        // SAFETY: every change makes a field that is checked before use.
        unsafe { import_command(&handle) }
            .err()
            .expect("rejected")
            .to_string()
    };
    let version = reject(&|h| h.abi_version = BASHKIT_COMMAND_ABI_VERSION_V1 + 1);
    assert!(version.contains("update both packages"), "{version}");
    reject(&|h| h.instance = std::ptr::null());
    reject(&|h| h.retain = None);
    reject(&|h| h.release = None);
    reject(&|h| h.vtable = std::ptr::null());
    let unnamed = export_command(CommandInfo::new("", "1"), Probe::default());
    // SAFETY: made by `export_command` and still held.
    assert!(unsafe { import_command(&unnamed.handle) }.is_err());
}

#[test]
fn works_on_a_current_thread_runtime_and_after_it() {
    let command = import(Probe::default());
    for _ in 0..2 {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let command = command.clone();
        rt.block_on(async move {
            let mut bash = Bash::builder().command("probe", command).build();
            assert_eq!(run(&mut bash, "echo x | probe cat").await.stdout, "x\n");
        });
    }
}
