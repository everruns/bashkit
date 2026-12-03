//! git benchmark: upstream git as a WASI guest (`git-wasi` feature).
//!
//! One warm session on a repository of 200 commits over 100 files; each case
//! is one `git` command through the bashkit interpreter, end to end. Cases
//! with child processes (`clone`, `gc`) also measure the process table and
//! pipes. The code kind (Pulley or native) is the build's: run once with
//! `--features git-wasi` and once with `--features git-wasi-native`.
//!
//! Run: `cargo bench --bench git --features git-wasi` or `just bench-git`
//! (both code kinds, saves results).

use bashkit::{Bash, GitConfig, SessionLimits};
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use tokio::runtime::Runtime;

const CODE: &str = if cfg!(feature = "git-wasi-native") {
    "native"
} else {
    "pulley"
};

const SETUP: &str = "git init -q /repo && cd /repo \
    && for i in $(seq 100); do echo $i > f$i.txt; done && git add . && git commit -q -m init \
    && for i in $(seq 200); do echo $i >> f$((i % 100 + 1)).txt; git commit -q -am c$i; done";

/// Read-only cases first; `gc` repacks (later iterations find it packed) and
/// `commit` grows the history, so they come last.
const CASES: &[(&str, &str)] = &[
    ("status", "cd /repo && git status --short"),
    ("log_oneline", "cd /repo && git log --oneline"),
    ("diff_stat", "cd /repo && git diff HEAD~50 --stat"),
    ("log_patch_20", "cd /repo && git log -p -n 20"),
    ("clone_local", "rm -rf /c && git clone -q /repo /c"),
    ("gc_repeat", "cd /repo && git gc -q"),
    ("commit", "cd /repo && git commit -q --allow-empty -m bench"),
];

fn bench_git(c: &mut Criterion) {
    let rt = Runtime::new().unwrap();
    let bash = tokio::sync::Mutex::new(
        Bash::builder()
            .git(GitConfig::new())
            .session_limits(SessionLimits::unlimited())
            .build(),
    );
    let r = rt.block_on(async { bash.lock().await.exec(SETUP).await.unwrap() });
    assert_eq!(r.exit_code, 0, "setup: {}", r.stderr);
    let mut group = c.benchmark_group("git");
    group.sample_size(10);
    for (name, script) in CASES {
        let r = rt.block_on(async { bash.lock().await.exec(script).await.unwrap() });
        assert_eq!(r.exit_code, 0, "{name}: {}", r.stderr);
        group.bench_with_input(BenchmarkId::new(CODE, name), script, |b, script| {
            b.to_async(&rt)
                .iter(|| async { bash.lock().await.exec(script).await.unwrap() });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_git);
criterion_main!(benches);
