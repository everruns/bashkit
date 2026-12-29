//! Grow the native stack on demand while polling interpreter futures.
//!
//! Decision (TM-DOS-142): every interpreter level (`execute_command`) is a
//! boxed future, but polling a nest of them still recurses on the caller's
//! native stack. Per-kind depth caps (functions, `source`, child shells,
//! `eval`) bound how many levels exist, yet their *product* (nested `if`s
//! inside a recursing function, `eval` inside functions, ...) could still
//! exhaust a 2 MiB tokio worker stack, and a stack overflow aborts the whole
//! process: every tenant in it. Rather than tuning ever more caps against
//! debug and release frame sizes, each command poll checks the remaining
//! stack and, when it is below [`RED_ZONE`], continues on a fresh heap
//! segment of [`SEGMENT`] bytes (`stacker`). The depth limits still bound
//! how many segments one execution can use, so memory stays bounded.
//!
//! On wasm `stacker` cannot switch stacks; the wrapper is a plain poll.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Remaining stack below which a poll moves to a new segment. Must exceed
/// the stack one interpreter level can use between two command polls in a
/// debug build (measured at ~150 KiB for an `eval` level).
#[cfg(not(target_family = "wasm"))]
const RED_ZONE: usize = 512 * 1024;

/// Size of each additional stack segment.
#[cfg(not(target_family = "wasm"))]
const SEGMENT: usize = 4 * 1024 * 1024;

#[cfg(not(any(target_family = "wasm", bashkit_asan)))]
use stacker::maybe_grow;

/// `stacker::maybe_grow` that tells AddressSanitizer about the new stack.
/// Without that, ASan takes the thread's stack for the current one, cannot
/// clear its marks when a panic unwinds, and reports valid writes as overflows.
/// The nightly ASan jobs build with `--cfg bashkit_asan`.
#[cfg(bashkit_asan)]
fn maybe_grow<R>(red_zone: usize, size: usize, run: impl FnOnce() -> R) -> R {
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::ptr::{null, null_mut};
    unsafe extern "C" {
        fn __sanitizer_start_switch_fiber(
            fake_stack_save: *mut *mut c_void,
            bottom: *const c_void,
            size: usize,
        );
        fn __sanitizer_finish_switch_fiber(
            fake_stack_save: *mut c_void,
            bottom_old: *mut *const c_void,
            size_old: *mut usize,
        );
    }

    if stacker::remaining_stack().is_some_and(|left| left >= red_zone) {
        return run();
    }
    let mut fake_stack = null_mut();
    let mut bottom = null();
    let mut bottom_size = 0;
    let result = stacker::grow(size, || {
        let pointer: usize;
        // SAFETY: copies the stack pointer into a register.
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("mov {}, rsp", out(reg) pointer, options(nomem, nostack));
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            std::arch::asm!("mov {}, sp", out(reg) pointer, options(nomem, nostack));
        }
        let left = stacker::remaining_stack().unwrap_or(size);
        // SAFETY: the bounds are those of the segment that this closure runs
        // on, and the matching switch back follows after `grow` returns.
        unsafe {
            __sanitizer_start_switch_fiber(&mut fake_stack, (pointer - left) as *const _, size);
            __sanitizer_finish_switch_fiber(null_mut(), &mut bottom, &mut bottom_size);
        }
        // A panic must not leave the segment before ASan knows the old stack.
        catch_unwind(AssertUnwindSafe(run))
    });
    // SAFETY: back on the stack that the first switch reported.
    unsafe {
        __sanitizer_start_switch_fiber(null_mut(), bottom, bottom_size);
        __sanitizer_finish_switch_fiber(fake_stack, null_mut(), null_mut());
    }
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

/// Future wrapper whose `poll` runs with at least [`RED_ZONE`] bytes of stack.
pub(crate) struct GrowStack<F: ?Sized>(Pin<Box<F>>);

impl<F: Future> GrowStack<F> {
    pub(super) fn new(inner: F) -> Self {
        Self(Box::pin(inner))
    }
}

impl<F: Future + ?Sized> GrowStack<F> {
    pub(crate) fn boxed(inner: Pin<Box<F>>) -> Self {
        Self(inner)
    }
}

impl<F: Future + ?Sized> Future for GrowStack<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = self.0.as_mut();
        #[cfg(not(target_family = "wasm"))]
        {
            maybe_grow(RED_ZONE, SEGMENT, || inner.poll(cx))
        }
        #[cfg(target_family = "wasm")]
        {
            inner.poll(cx)
        }
    }
}

/// Stack for one synchronous parser or evaluator, such as a jq run. Only the
/// pages it touches take memory.
#[cfg(not(target_family = "wasm"))]
const EVALUATOR_STACK: usize = 64 * 1024 * 1024;

/// Run an evaluator that recurses natively. Its own depth limits are tuned to
/// this stack, so they hold on any thread that calls Bashkit (TM-DOS-110).
pub(crate) fn on_evaluator_stack<R>(run: impl FnOnce() -> R) -> R {
    #[cfg(not(target_family = "wasm"))]
    {
        maybe_grow(EVALUATOR_STACK / 2, EVALUATOR_STACK, run)
    }
    #[cfg(target_family = "wasm")]
    {
        run()
    }
}

/// Whether a natively recursing evaluator should stop before the stack ends.
#[cfg(feature = "jq")]
pub(crate) fn evaluator_stack_is_low() -> bool {
    #[cfg(not(target_family = "wasm"))]
    {
        stacker::remaining_stack().is_some_and(|left| left < EVALUATOR_STACK / 4)
    }
    #[cfg(target_family = "wasm")]
    {
        false
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    /// Leave marks in ASan's shadow memory below the caller, then unwind.
    /// ASan keeps frames above 64 KiB on the real stack, smaller ones elsewhere.
    #[inline(never)]
    fn panic_below(depth: usize) -> usize {
        let mut frame = [1u8; 70_000];
        std::hint::black_box(&mut frame);
        if depth == 0 {
            std::panic::resume_unwind(Box::new("stop"));
        }
        usize::from(frame[depth]) + panic_below(depth - 1)
    }

    #[inline(never)]
    fn write_below(depth: usize) -> usize {
        let mut frame = [0u8; 100_000];
        std::hint::black_box(&mut frame).fill(1);
        if depth == 0 {
            return 0;
        }
        usize::from(frame[depth]) + write_below(depth - 1)
    }

    fn panics_and_goes_on() {
        assert!(std::panic::catch_unwind(|| panic_below(8)).is_err());
        assert_eq!(write_below(5), 5);
    }

    /// An evaluator that panics on its own stack leaves every stack usable.
    /// The nightly ASan job reported such writes as overflows.
    #[test]
    fn every_stack_is_usable_after_a_panic() {
        for _ in 0..3 {
            // Two segments, so that one of them lies far from the thread's stack.
            maybe_grow(usize::MAX, EVALUATOR_STACK, || {
                panics_and_goes_on();
                maybe_grow(usize::MAX, EVALUATOR_STACK, panics_and_goes_on);
                let through = std::panic::catch_unwind(|| {
                    maybe_grow(usize::MAX, EVALUATOR_STACK, || panic_below(8))
                });
                assert!(through.is_err());
                panics_and_goes_on();
            });
            panics_and_goes_on();
        }
    }
}
