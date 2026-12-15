//! A hand-written global allocator that meters through the public
//! `bashkit::vm_meter::{charge_current, refund_current}` hooks instead of
//! `MeteredAllocator` (for embedders that already wrap their allocator, such
//! as a metrics or tracking allocator).
//!
//! Needs its own binary: the global allocator is process-wide.

use std::alloc::{GlobalAlloc, Layout, System};

struct TrackingAlloc;

// SAFETY: forwards every call unchanged to `System`; the hooks never allocate.
unsafe impl GlobalAlloc for TrackingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let ptr = unsafe { System.alloc(layout) };
        #[cfg(any(feature = "python", feature = "typescript"))]
        if !ptr.is_null() {
            bashkit::vm_meter::charge_current(layout.size());
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        #[cfg(any(feature = "python", feature = "typescript"))]
        if !ptr.is_null() {
            bashkit::vm_meter::charge_current(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        #[cfg(any(feature = "python", feature = "typescript"))]
        bashkit::vm_meter::refund_current(layout.size());
        // SAFETY: forwarded unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        #[cfg(any(feature = "python", feature = "typescript"))]
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                bashkit::vm_meter::charge_current(new_size - layout.size());
            } else {
                bashkit::vm_meter::refund_current(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: TrackingAlloc = TrackingAlloc;

#[cfg(any(feature = "python", feature = "typescript"))]
#[path = "support/metered_runtime_checks.rs"]
mod checks;

/// Outside any VM window the hooks are no-ops.
#[cfg(any(feature = "python", feature = "typescript"))]
#[test]
fn hooks_are_noops_outside_a_vm() {
    bashkit::vm_meter::charge_current(usize::MAX);
    bashkit::vm_meter::refund_current(usize::MAX);
}

#[cfg(feature = "python")]
mod python {
    use super::checks::python;

    #[tokio::test]
    async fn python3_runs_with_manual_hooks() {
        python::runs().await;
    }

    #[tokio::test]
    async fn python3_memory_limit_with_manual_hooks() {
        python::memory_limit_raises_memory_error().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn python3_tenants_isolated_with_manual_hooks() {
        python::tenants_are_isolated().await;
    }
}

#[cfg(feature = "typescript")]
mod typescript {
    use super::checks::typescript;

    #[tokio::test]
    async fn ts_runs_with_manual_hooks() {
        typescript::runs().await;
    }

    #[tokio::test]
    async fn ts_memory_limit_with_manual_hooks() {
        typescript::memory_limit_stops_growth().await;
    }
}
