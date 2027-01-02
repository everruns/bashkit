//! THREAT[TM-DOS-166]: `MemoryLimits` cap a script, not each of its shells.
//!
//! Every fork used to start with counters of its own, so 60 background jobs
//! held 60 times `max_total_variable_bytes`. The same goes for array entries
//! and functions, and for coprocs, pipeline stages and nested subshells.

use bashkit::{Bash, ExecResult, MemoryLimits};

fn bash(limits: MemoryLimits) -> Bash {
    Bash::builder().memory_limits(limits).build()
}

/// `x` is 40 KiB.
const X: &str = "x=xxxxxxxxxx; for i in {1..12}; do x=$x$x; done";

/// stdout and stderr of a script under a limit of 100 kB, or its error.
async fn run(script: &str) -> Result<ExecResult, String> {
    bash(MemoryLimits::new().max_total_variable_bytes(100_000))
        .exec(script)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn jobs_share_the_variable_byte_limit() {
    let r = run(&format!(
        "mk() {{ {X}; sleep 0.2; echo ${{#x}}; }}
         for ((n=0;n<10;n++)); do mk & done; wait; echo end"
    ))
    .await
    .unwrap();
    // Two shells of 40 KiB fit, and the main shell goes on.
    assert_eq!(r.stdout, "40960\n40960\nend\n", "{}", r.stderr);
    assert!(r.stderr.contains("variable byte limit (100000) exceeded"));
}

#[tokio::test]
async fn jobs_of_jobs_share_it_too() {
    let r = run(&format!(
        "mk() {{ {X}; sleep 0.2; echo ${{#x}}; }}
         for ((n=0;n<3;n++)); do {{ mk & mk & wait; }} & done; wait"
    ))
    .await
    .unwrap();
    assert_eq!(r.stdout, "40960\n40960\n", "{}", r.stderr);
}

#[tokio::test]
async fn a_finished_job_gives_its_share_back() {
    let r = run(&format!(
        "for ((n=0;n<10;n++)); do {{ {X}; sleep 0.01; echo ${{#x}}; }} & wait; done
         {X}; y=$x; echo ${{#y}}"
    ))
    .await
    .unwrap();
    assert_eq!(r.stdout, "40960\n".repeat(11), "{}", r.stderr);
    assert_eq!(r.stderr, "");
}

#[tokio::test]
async fn a_killed_job_gives_its_share_back() {
    let r = run(&format!(
        "for ((n=0;n<5;n++)); do {{ {X}; y=$x; sleep 9; }} & kill $!; wait; done 2>/dev/null
         {X}; y=$x; echo ${{#y}}"
    ))
    .await
    .unwrap();
    assert_eq!(r.stdout, "40960\n", "{}", r.stderr);
}

#[tokio::test]
async fn an_aborted_call_leaves_nothing_behind() {
    let mut bash = bash(MemoryLimits::new().max_total_variable_bytes(100_000));
    for _ in 0..5 {
        let script = format!("{{ {X}; y=$x; sleep 9; }} & (sleep 9)");
        let cut = tokio::time::timeout(std::time::Duration::from_millis(50), bash.exec(&script));
        assert!(cut.await.is_err());
    }
    let r = bash
        .exec(&format!("{X}; y=$x; echo ${{#y}}"))
        .await
        .unwrap();
    assert_eq!(r.stdout, "40960\n");
}

#[tokio::test]
async fn pipeline_stages_share_it() {
    let stage = format!("{{ {X}; sleep 0.1; echo ${{#x}} >&2; }}");
    let ok = run(&format!("{stage} | {stage}")).await.unwrap();
    assert_eq!(ok.stderr, "40960\n40960\n");
    let error = run(&format!("{stage} | {stage} | {stage} | {stage}"))
        .await
        .unwrap_err();
    assert!(error.contains("variable byte limit"), "{error}");
}

#[tokio::test]
async fn coprocs_share_it() {
    let r = run(&format!(
        "{X}; y=$x; coproc C {{ z=$x; sleep 0.1; echo ${{#z}} >&2; }}; wait; echo ${{#y}}"
    ))
    .await
    .unwrap();
    assert_eq!(r.stdout, "40960\n");
    assert!(r.stderr.contains("variable byte limit"), "{}", r.stderr);
}

#[tokio::test]
async fn array_entries_and_functions_are_shared() {
    let jobs = |body: &str| {
        format!("for ((n=0;n<10;n++)); do {{ {body}; sleep 0.1; echo ok; }} & done; wait")
    };
    let mut b = bash(MemoryLimits::new().max_array_entries(1000));
    let r = b.exec(&jobs("a=({1..300})")).await.unwrap();
    assert_eq!(r.stdout, "ok\n".repeat(3), "{}", r.stderr);
    assert!(r.stderr.contains("array entry limit"));

    let mut b = bash(MemoryLimits::new().max_function_count(4));
    let r = b.exec(&jobs("f() { :; }; g() { :; }")).await.unwrap();
    assert_eq!(r.stdout, "ok\n".repeat(2), "{}", r.stderr);
    assert!(r.stderr.contains("function count limit"));
}

/// The first command of a fork copies what it inherits, `$_` alone does that.
#[tokio::test]
async fn copies_of_inherited_data_are_bounded() {
    // 655,360 bytes, so 12 copies fit into eight times 1,000,000.
    let big = "x=xxxxxxxxxx; for i in {1..16}; do x=$x$x; done";
    let limits = || MemoryLimits::new().max_total_variable_bytes(1_000_000);
    for (state, most) in [
        (big.to_string(), 12),
        (format!("{big}; a[0]=${{x:0:300000}}; x="), 26),
        (format!("{big}; alias q=\"$x\"; x="), 12),
    ] {
        let r = bash(limits())
            .exec(&format!(
                "{state}; for ((n=0;n<40;n++)); do {{ sleep 0.1; echo ok; }} & done >/out; wait
                 grep -c '^ok$' /out"
            ))
            .await
            .unwrap();
        let ran: usize = r.stdout.trim().parse().unwrap();
        assert!((8..=most).contains(&ran), "{ran} jobs, {}", r.stderr);
        assert!(r.stderr.contains("fork: Cannot allocate memory"));
    }

    let nested = (0..20).fold("echo in".to_string(), |inner, _| format!("(y=1; {inner})"));
    let error = bash(limits())
        .exec(&format!("{big}; {nested}"))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("inherited by live subshells"), "{error}");
}

#[tokio::test]
async fn positional_parameters_are_part_of_a_fork() {
    let set = "x=xxxxxxxxxx; for i in {1..19}; do x=$x$x; done; set -- $x $x; x=";
    let r = Bash::new()
        .exec(&format!(
            "{set}; for ((n=0;n<20;n++)); do {{ sleep 0.1; echo ok; }} & done; wait"
        ))
        .await;
    match r {
        Ok(r) => assert!(r.stdout.lines().count() <= 3, "{}", r.stdout),
        Err(e) => assert!(e.to_string().contains("live intermediate bytes"), "{e}"),
    }
}

/// What people write: a few MB, and several shells that read them.
#[tokio::test]
async fn ordinary_parallel_scripts_still_run() {
    let mb = "x=xxxxxxxxxx; for i in {1..17}; do x=$x$x; done";
    let r = Bash::new()
        .exec(&format!(
            "{mb}; for ((n=0;n<40;n++)); do {{ sleep 0.1; echo ${{#x}}; }} & done; wait"
        ))
        .await
        .unwrap();
    assert_eq!(r.stdout, "1310720\n".repeat(40), "{}", r.stderr);

    let r = Bash::new()
        .exec(
            "x=xxxxxxxxx; for i in {1..20}; do x=$x$x; done
             echo \"$x\" | cat | tr x y | cut -c1-5
             f() { :; }; for ((n=0;n<200;n++)); do y=$(echo $(echo $n)); done; echo $y",
        )
        .await
        .unwrap();
    assert_eq!(r.stdout, "yyyyy\n199\n", "{}", r.stderr);
}
