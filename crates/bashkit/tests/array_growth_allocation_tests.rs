//! Loops over shell state cost the same per step however much state there is:
//! four times the steps may allocate about four times the bytes, not sixteen
//! (#3202: `a+=(x)` rebuilt the whole array every time).
//!
//! Decision: measured in bytes allocated, not seconds, so the answer does not
//! depend on the machine; that needs a `#[global_allocator]`, hence the separate
//! test binary (as `headtail_allocation_tests`). One test, since the counter is
//! process-wide.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use bashkit::{Bash, ExecutionLimits};

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// `N` is the number of steps; `a` starts with `N` elements where `setup` says.
const FILLED: &str = "mapfile -t a < <(seq 1 N); ";
const LOOPS: &[(&str, &str)] = &[
    ("", "a+=(\"$i\")"),
    ("", "a+=(\"$i\" x)"),
    ("", "a+=([i]=x)"),
    ("", "a[i]=x"),
    ("", "a[${#a[@]}]=x"),
    ("a=([7]=x); ", "a+=(\"$i\")"),
    ("declare -n r=a; ", "r+=(\"$i\")"),
    ("", "declare -a a+=(\"$i\")"),
    ("declare -A m; ", "m[k$i]=x"),
    ("declare -A m; ", "m+=([k$i]=x)"),
    ("", "((a[i]=i))"),
    ("", "printf -v \"a[i]\" x"),
    (FILLED, "x=${a[i]}"),
    (FILLED, "x=${a[-1]}"),
    (FILLED, "a[-1]=x"),
    (FILLED, "a[i]+=y"),
    (FILLED, "x=${#a[@]}"),
    (FILLED, "((x=a[i]))"),
    (FILLED, "[[ -v a[i] ]]"),
    (FILLED, "unset 'a[i]'"),
    (FILLED, "unset 'a[-1]'"),
    (FILLED, "a+=(x); unset 'a[0]'"),
    (FILLED, "f"),
    (FILLED, "g"),
    (FILLED, "h"),
    (FILLED, "( : )"),
    (FILLED, "x=$(:)"),
    (FILLED, ": | :"),
    ("set -- $(seq 1 N); ", "x=$1"),
    ("set -- $(seq 1 N); ", "shift"),
    (
        "set -- $(for ((i = 0; i < N; i++)); do echo -v; done); ",
        "getopts v o",
    ),
    ("", "read -r x <<< \"$i\""),
    ("", "echo \"$i\""),
];

async fn allocated_by(setup: &str, step: &str, steps: usize) -> usize {
    let limits = ExecutionLimits::new()
        .max_commands(10_000_000)
        .max_loop_iterations(10_000_000)
        .max_total_loop_iterations(10_000_000);
    let mut bash = Bash::builder().limits(limits).build();
    bash.exec("f() { :; }; g() { local a; }; h() { local a=(1); a+=(2); }")
        .await
        .unwrap();
    let setup = setup.replace('N', &steps.to_string());
    let script = format!("{setup}for ((i = 0; i < {steps}; i++)); do {step}; done > /dev/null");
    let before = ALLOCATED.load(Ordering::Relaxed);
    let result = bash.exec(&script).await.unwrap();
    assert!(result.stderr.is_empty(), "{script}: {}", result.stderr);
    ALLOCATED.load(Ordering::Relaxed) - before
}

#[tokio::test(flavor = "current_thread")]
async fn loops_over_shell_state_allocate_in_proportion_to_their_steps() {
    let mut grew = Vec::new();
    for (setup, step) in LOOPS {
        let small = allocated_by(setup, step, 500).await;
        let large = allocated_by(setup, step, 2000).await;
        let ratio = large as f64 / small as f64;
        if ratio > 7.0 {
            grew.push(format!(
                "{setup}{step}: x{ratio:.1} ({small} to {large} bytes)"
            ));
        }
    }
    assert!(
        grew.is_empty(),
        "4 times the steps should allocate about 4 times as much:\n{}",
        grew.join("\n")
    );
}
