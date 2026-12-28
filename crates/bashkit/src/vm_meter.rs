//! Per-VM memory metering for the embedded Monty and ZapCode interpreters.
//!
//! Important decision (security): neither interpreter can safely bound its own
//! heap in a multi-tenant process. Monty 1.x enforces `max_memory` through a
//! process-wide counter that only `monty-alloc` (installed as the global
//! allocator, aborting the process at its hard limit) writes, and ZapCode 1.5.1
//! never reads `memory_limit_bytes` at all. Instead:
//!
//! - [`MeteredAllocator`](struct@MeteredAllocator) wraps `System` (or any other `GlobalAlloc`, see
//!   [`MeteredAllocator::new`]) and charges each allocation to the
//!   meter of the VM currently running *on this thread*, if any. Monty's
//!   `start`/`resume` calls and ZapCode's run/resume steps are synchronous, so
//!   the "VM window" is exact: no other task can run on the thread while it is
//!   open.
//! - Monty's memory probe (`set_memory_probe`, pydantic/monty#740) reads that
//!   thread's meter, so every in-VM memory check sees only its own VM.
//!   Monty's checkpoint hook runs bashkit's shared `ExecutionBudget` check
//!   (cancellation, deadline, work units) at VM time checkpoints.
//! - ZapCode (vendored, `bashkit fork:` edits) checks `over_limit` at every
//!   instruction and calls `reserve` before operations whose output can be
//!   far larger than their inputs (see `zapcode_guard.rs`).
//!
//! The allocator never aborts and never refuses: the VM stops with a memory
//! error at its next checkpoint. Frees outside a window are not refunded, so
//! the meter can only over-count (the safe direction).
//!
//! A `#[global_allocator]` in a `cdylib` only governs that library's Rust
//! allocations, so the Python/Node/C bindings can install this without touching
//! CPython's or Node's allocator. Rust embedders opt in explicitly; without it,
//! `python3` and `ts`/`node` fail closed (see `allocator_installed`).
//!
//! See knowledge/runtimes/python-builtin.md and runtimes/zapcode-runtime.md.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

#[cfg(feature = "python")]
use monty_types::ResourceError;

/// Monty heap bytes per shared work unit (matches the 0.0.19 accounting).
const BYTES_PER_WORK_UNIT: usize = 64;

/// Accounting for one VM run. Only touched from inside a VM window on the
/// thread running that window, so relaxed atomics suffice (they exist only to
/// make the type `Sync` for the raw pointer the allocator reads).
#[derive(Debug, Default)]
pub(crate) struct VmMeter {
    live: AtomicUsize,
    peak: AtomicUsize,
    checkpoints: AtomicU64,
    charged: AtomicUsize,
    budget: Option<crate::limits::ExecutionBudget>,
    /// Byte limit checked by [`over_limit`]/[`reserve`]; 0 = none (Monty
    /// enforces its own limit through the probe).
    limit: usize,
    /// Set when a [`reserve`] call refused; the VM fails at its next check.
    exceeded: AtomicBool,
}

impl VmMeter {
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(crate) fn new(budget: Option<crate::limits::ExecutionBudget>) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    /// Meter that refuses growth past `limit` bytes (ZapCode).
    #[cfg_attr(not(feature = "typescript"), allow(dead_code))]
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    /// Bytes this VM currently holds.
    /// True when this meter holds more than its limit or refused a
    /// [`reserve`]; usable between steps, outside any window.
    #[cfg_attr(not(feature = "typescript"), allow(dead_code))]
    pub(crate) fn is_over_limit(&self) -> bool {
        self.limit > 0 && (self.exceeded.load(Ordering::Relaxed) || self.live() > self.limit)
    }

    #[cfg(feature = "typescript")]
    pub(crate) fn memory_remaining(&self) -> usize {
        if self.limit == 0 {
            usize::MAX
        } else {
            self.limit.saturating_sub(self.live())
        }
    }

    pub(crate) fn live(&self) -> usize {
        self.live.load(Ordering::Relaxed)
    }

    /// Highest `live` value seen.
    pub(crate) fn peak(&self) -> usize {
        self.peak.load(Ordering::Relaxed)
    }

    #[inline]
    fn charge(&self, size: usize) {
        let live = self
            .live
            .fetch_add(size, Ordering::Relaxed)
            .saturating_add(size);
        if live > self.peak.load(Ordering::Relaxed) {
            self.peak.store(live, Ordering::Relaxed);
        }
    }

    #[inline]
    fn refund(&self, size: usize) {
        let live = self.live.load(Ordering::Relaxed);
        self.live
            .store(live.saturating_sub(size), Ordering::Relaxed);
    }

    /// Shared-budget work at one VM checkpoint: cancellation/deadline check,
    /// one unit per 64 checkpoints, and heap peak growth past what was already
    /// charged (one unit per [`BYTES_PER_WORK_UNIT`]).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    fn checkpoint(&self) -> Result<(), crate::limits::LimitExceeded> {
        let Some(budget) = &self.budget else {
            return Ok(());
        };
        budget.check()?;
        let n = self.checkpoints.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_multiple_of(64) {
            budget.consume_work(1)?;
        }
        let peak = self.peak();
        let charged = self.charged.load(Ordering::Relaxed);
        if peak > charged {
            let units = peak.div_ceil(BYTES_PER_WORK_UNIT) - charged.div_ceil(BYTES_PER_WORK_UNIT);
            self.charged.store(peak, Ordering::Relaxed);
            budget.consume_work(u64::try_from(units).unwrap_or(u64::MAX))?;
        }
        Ok(())
    }
}

thread_local! {
    // Const-initialised, no destructor: safe to read from inside the allocator,
    // including during thread teardown.
    static CURRENT: Cell<*const VmMeter> = const { Cell::new(std::ptr::null()) };
}

#[inline]
fn with_current(f: impl FnOnce(&VmMeter)) {
    let ptr = CURRENT.try_with(Cell::get).unwrap_or(std::ptr::null());
    if !ptr.is_null() {
        // SAFETY: `ptr` is only non-null while a `VmWindow` borrowing the meter
        // is alive on this thread (see `VmWindow::enter`).
        f(unsafe { &*ptr });
    }
}

/// Global allocator that charges allocations made inside a Monty or ZapCode VM
/// window to that VM, forwarding every call to the allocator it wraps.
///
/// The wrapped allocator defaults to [`System`]; install the default in the
/// final binary or `cdylib`:
///
/// ```rust,ignore
/// #[global_allocator]
/// static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;
/// ```
///
/// Keep your own allocator (mimalloc, jemalloc, ...) by wrapping it:
///
/// ```rust,ignore
/// #[global_allocator]
/// static GLOBAL: bashkit::MeteredAllocator<mimalloc::MiMalloc> =
///     bashkit::MeteredAllocator::new(mimalloc::MiMalloc);
///
/// // or, with jemalloc (one global allocator per binary):
/// // #[global_allocator]
/// // static GLOBAL: bashkit::MeteredAllocator<tikv_jemallocator::Jemalloc> =
/// //     bashkit::MeteredAllocator::new(tikv_jemallocator::Jemalloc);
/// ```
///
/// Metering does not depend on which allocator serves a block. Outside a VM
/// window each call costs one extra thread-local load. Embedders that already
/// wrap their allocator can call [`charge_current`] and [`refund_current`]
/// from their own `GlobalAlloc` instead.
// Decision: a braced generic struct plus a same-named constant (below) keeps
// the 0.23 spelling `static A: MeteredAllocator = MeteredAllocator;` working.
// Types and values live in different namespaces, so the constant only answers
// the value-position use the old unit struct served.
#[derive(Debug, Default, Clone, Copy)]
pub struct MeteredAllocator<A: GlobalAlloc = System> {
    inner: A,
}

impl<A: GlobalAlloc> MeteredAllocator<A> {
    /// Meter allocations served by `inner`.
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }

    /// The wrapped allocator.
    pub const fn inner(&self) -> &A {
        &self.inner
    }
}

impl MeteredAllocator<System> {
    /// The default metered allocator, wrapping [`System`].
    pub const SYSTEM: Self = Self::new(System);
}

/// Value of the default [`MeteredAllocator`](struct@MeteredAllocator) (wrapping [`System`]), so
/// `static ALLOC: MeteredAllocator = MeteredAllocator;` keeps compiling.
#[allow(non_upper_case_globals)]
pub const MeteredAllocator: MeteredAllocator = MeteredAllocator::SYSTEM;

// Decision: `inline(never)`, because the compiler otherwise copies the metering
// into every allocation and free in the binary: 4 MB of the Node binding. Seven
// timed scripts ran as fast with the call.
//
// SAFETY: every method forwards its arguments unchanged to `inner` and returns
// what `inner` returned; the accounting never allocates or touches the block.
unsafe impl<A: GlobalAlloc> GlobalAlloc for MeteredAllocator<A> {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let ptr = unsafe { self.inner.alloc(layout) };
        if !ptr.is_null() {
            charge_current(layout.size());
        }
        ptr
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let ptr = unsafe { self.inner.alloc_zeroed(layout) };
        if !ptr.is_null() {
            charge_current(layout.size());
        }
        ptr
    }

    #[inline(never)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        refund_current(layout.size());
        // SAFETY: `ptr`/`layout` come from this allocator, which got them
        // from `inner`.
        unsafe { self.inner.dealloc(ptr, layout) };
    }

    #[inline(never)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let new_ptr = unsafe { self.inner.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                charge_current(new_size - layout.size());
            } else {
                refund_current(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

/// Charge `bytes` to the Monty or ZapCode VM running on this thread, if any.
///
/// For embedders that write their own `GlobalAlloc` instead of using
/// [`MeteredAllocator`](struct@MeteredAllocator): call it after every successful `alloc`/`alloc_zeroed`
/// (with `layout.size()`) and after a growing `realloc` (with the growth).
/// Never allocates, never blocks, never panics; outside a VM window it is one
/// thread-local load.
#[inline]
pub fn charge_current(bytes: usize) {
    with_current(|m| m.charge(bytes));
}

/// Refund `bytes` to the VM running on this thread, if any.
///
/// Call it on every `dealloc` (with `layout.size()`) and after a shrinking
/// `realloc` (with the shrink). Frees outside a VM window are not refunded,
/// so a meter can only over-count. Never allocates, never blocks, never
/// panics.
#[inline]
pub fn refund_current(bytes: usize) {
    with_current(|m| m.refund(bytes));
}

/// RAII guard: while alive, allocations on this thread charge `meter`.
#[must_use]
pub(crate) struct VmWindow<'a> {
    previous: *const VmMeter,
    _meter: std::marker::PhantomData<&'a VmMeter>,
}

impl<'a> VmWindow<'a> {
    /// Open a window. The guard is lifetime-bound to `meter` and `!Send`,
    /// ensuring it drops before `meter` and cannot be held across `.await`.
    pub(crate) fn enter(meter: &'a VmMeter) -> Self {
        let previous = CURRENT.with(|c| c.replace(meter as *const VmMeter));
        Self {
            previous,
            _meter: std::marker::PhantomData,
        }
    }
}

impl Drop for VmWindow<'_> {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.previous));
    }
}

#[cfg(feature = "python")]
fn probe() -> usize {
    let mut used = 0;
    with_current(|m| used = m.live());
    used
}

#[cfg(feature = "python")]
fn checkpoint_hook() -> Result<(), ResourceError> {
    let mut result = Ok(());
    with_current(|m| {
        if m.checkpoint().is_err() {
            // Monty has no host-defined error variant; the shared budget keeps
            // the precise poisoned reason. An uncatchable memory error only
            // stops the VM here (same as the 0.0.19 BudgetTracker).
            result = Err(ResourceError::Memory { limit: 0, used: 1 });
        }
    });
    result
}

/// Whether the global allocator charges VM meters (checked once): either
/// [`MeteredAllocator`](struct@MeteredAllocator) around any allocator, or a hand-written one calling
/// [`charge_current`]. Probes behaviour, not the allocator type.
pub(crate) fn allocator_installed() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(|| {
        let meter = VmMeter::default();
        {
            let _w = VmWindow::enter(&meter);
            let probe_alloc = std::hint::black_box(vec![0u8; 256]);
            drop(probe_alloc);
        }
        meter.peak() > 0
    })
}

/// True when the VM running on this thread holds more than its limit, or a
/// [`reserve`] call already refused. False outside a window or without a limit.
#[cfg_attr(not(feature = "typescript"), allow(dead_code))]
pub(crate) fn over_limit() -> bool {
    let mut over = false;
    with_current(|m| over = m.is_over_limit());
    over
}

/// Ask whether the VM on this thread may grow by `bytes` more. Refusal is
/// sticky ([`over_limit`] then reports it), so callers that cannot return an
/// error can return a cheap placeholder and let the next check stop the VM.
/// Outside a window there is no meter, and growth is refused past
/// [`UNMETERED_LIMIT`] so a stray conversion cannot request unbounded memory.
#[cfg_attr(not(feature = "typescript"), allow(dead_code))]
pub(crate) fn reserve(bytes: usize) -> bool {
    let mut metered = false;
    let mut ok = true;
    with_current(|m| {
        if m.limit > 0 {
            metered = true;
            ok = m.live().saturating_add(bytes) <= m.limit;
            if !ok {
                m.exceeded.store(true, Ordering::Relaxed);
            }
        }
    });
    if metered {
        ok
    } else {
        bytes <= UNMETERED_LIMIT
    }
}

/// Bytes the VM on this thread may still grow by ([`UNMETERED_LIMIT`]
/// outside a metered window).
#[cfg_attr(not(feature = "typescript"), allow(dead_code))]
pub(crate) fn remaining() -> usize {
    let mut left = UNMETERED_LIMIT;
    with_current(|m| {
        if m.limit > 0 {
            left = m.limit.saturating_sub(m.live());
        }
    });
    left
}

/// Growth cap for [`reserve`] outside any metered window: the default
/// `RuntimeLimits::max_memory`.
pub(crate) const UNMETERED_LIMIT: usize = 64 * 1024 * 1024;

/// Install Monty's memory probe and checkpoint hook (once per process) and
/// report whether the global allocator charges VM meters ([`MeteredAllocator`](struct@MeteredAllocator)
/// around any allocator, or one calling [`charge_current`]/[`refund_current`]).
/// Returns an error message when Monty must fail closed.
#[cfg(feature = "python")]
pub(crate) fn ensure_metering() -> Result<(), &'static str> {
    static STATE: OnceLock<Result<(), &'static str>> = OnceLock::new();
    *STATE.get_or_init(|| {
        if !allocator_installed() {
            return Err(
                "python3: Monty memory limits need bashkit::MeteredAllocator (around any allocator) or a vm_meter::charge_current/refund_current wrapper as the global allocator",
            );
        }
        monty_types::set_memory_probe(probe)
            .map_err(|_| "python3: another Monty memory probe is already installed")?;
        monty_types::set_checkpoint_hook(checkpoint_hook)
            .map_err(|_| "python3: another Monty checkpoint hook is already installed")?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_window_nested_enter_and_drop_restores_previous_meter() {
        let outer = VmMeter::with_limit(1024);
        let inner = VmMeter::with_limit(256);

        assert!(!over_limit());
        assert_eq!(remaining(), UNMETERED_LIMIT);

        {
            let _w_outer = VmWindow::enter(&outer);
            assert_eq!(remaining(), 1024);
            assert!(reserve(512));
            assert!(!over_limit());

            // Inner window shadows outer and must restore outer even across unwind.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _w_inner = VmWindow::enter(&inner);
                assert_eq!(remaining(), 256);
                assert!(!reserve(512));
                assert!(over_limit());
                panic!("simulated VM panic inside window");
            }));
            assert!(panicked.is_err());

            // Outer must be active again and unaffected by inner's exceeded flag.
            assert!(inner.is_over_limit());
            assert!(!outer.is_over_limit());
            assert!(!over_limit());
            assert_eq!(remaining(), 1024);
        }

        // After outer drops, no meter is active on this thread.
        assert!(!over_limit());
        assert_eq!(remaining(), UNMETERED_LIMIT);
    }

    #[test]
    fn metered_allocator_direct_alloc_realloc_dealloc_charges_and_refunds() {
        let meter = VmMeter::with_limit(4096);
        let _w = VmWindow::enter(&meter);

        let layout = Layout::from_size_align(128, 8).unwrap();
        // SAFETY: layout has non-zero size and valid power-of-two alignment.
        let ptr = unsafe { MeteredAllocator.alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        // SAFETY: ptr is valid for 128 initialized zero bytes.
        let slice = unsafe { std::slice::from_raw_parts(ptr, 128) };
        assert!(slice.iter().all(|&b| b == 0));
        assert_eq!(meter.live(), 128);
        assert_eq!(meter.peak(), 128);

        // Grow via realloc: +128 bytes charged.
        // SAFETY: ptr came from MeteredAllocator with `layout`, new_size > 0.
        let ptr = unsafe { MeteredAllocator.realloc(ptr, layout, 256) };
        assert!(!ptr.is_null());
        let grown_layout = Layout::from_size_align(256, 8).unwrap();
        assert_eq!(meter.live(), 256);
        assert_eq!(meter.peak(), 256);

        // Shrink via realloc: 192 bytes refunded, peak stays at 256.
        // SAFETY: ptr came from MeteredAllocator with `grown_layout`, new_size > 0.
        let ptr = unsafe { MeteredAllocator.realloc(ptr, grown_layout, 64) };
        assert!(!ptr.is_null());
        let shrunk_layout = Layout::from_size_align(64, 8).unwrap();
        assert_eq!(meter.live(), 64);
        assert_eq!(meter.peak(), 256);

        // SAFETY: ptr came from MeteredAllocator with `shrunk_layout`.
        unsafe { MeteredAllocator.dealloc(ptr, shrunk_layout) };
        assert_eq!(meter.live(), 0);
        assert_eq!(meter.peak(), 256);
    }

    #[test]
    fn unmetered_reserve_enforces_cap_outside_window() {
        assert!(reserve(0));
        assert!(reserve(UNMETERED_LIMIT));
        assert!(!reserve(UNMETERED_LIMIT + 1));
    }
}
