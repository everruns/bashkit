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
            stacker::maybe_grow(RED_ZONE, SEGMENT, || inner.poll(cx))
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
        stacker::maybe_grow(EVALUATOR_STACK / 2, EVALUATOR_STACK, run)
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
