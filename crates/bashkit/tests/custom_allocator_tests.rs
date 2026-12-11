//! `MeteredAllocator<A>` around a non-`System` allocator.
//!
//! Needs its own binary: the global allocator is process-wide. `TaggedAlloc`
//! stands in for mimalloc/jemalloc (no new dependency) and counts its calls,
//! proving `MeteredAllocator` forwards to the wrapped allocator while Monty and
//! ZapCode memory limits keep working.

#![cfg(any(feature = "python", feature = "typescript"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TaggedAlloc {
    calls: AtomicUsize,
}

// SAFETY: forwards every call unchanged to `System`.
unsafe impl GlobalAlloc for TaggedAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.calls.fetch_add(1, Ordering::Relaxed);
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.calls.fetch_add(1, Ordering::Relaxed);
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.calls.fetch_add(1, Ordering::Relaxed);
        // SAFETY: forwarded unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: bashkit::MeteredAllocator<TaggedAlloc> =
    bashkit::MeteredAllocator::new(TaggedAlloc {
        calls: AtomicUsize::new(0),
    });

#[path = "support/metered_runtime_checks.rs"]
mod checks;

/// The 0.23 spelling, with no type argument, still names the `System` form.
#[test]
fn default_spelling_still_compiles() {
    const _DEFAULT: bashkit::MeteredAllocator = bashkit::MeteredAllocator;
    const _EXPLICIT: bashkit::MeteredAllocator<System> = bashkit::MeteredAllocator::SYSTEM;
    let _: &System = bashkit::MeteredAllocator.inner();
}

#[test]
fn wrapped_allocator_serves_allocations() {
    let before = GLOBAL.inner().calls.load(Ordering::Relaxed);
    let v = std::hint::black_box(vec![1u8; 4096]);
    drop(v);
    assert!(GLOBAL.inner().calls.load(Ordering::Relaxed) > before);
}

#[cfg(feature = "python")]
mod python {
    use super::checks::python;

    #[tokio::test]
    async fn python3_runs_with_custom_allocator() {
        python::runs().await;
    }

    #[tokio::test]
    async fn python3_memory_limit_with_custom_allocator() {
        python::memory_limit_raises_memory_error().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn python3_tenants_isolated_with_custom_allocator() {
        python::tenants_are_isolated().await;
    }
}

#[cfg(feature = "typescript")]
mod typescript {
    use super::checks::typescript;

    #[tokio::test]
    async fn ts_runs_with_custom_allocator() {
        typescript::runs().await;
    }

    #[tokio::test]
    async fn ts_memory_limit_with_custom_allocator() {
        typescript::memory_limit_stops_growth().await;
    }
}
