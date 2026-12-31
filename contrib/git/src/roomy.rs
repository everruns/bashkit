//! Room on the native stack for the futures of whole commands.
//!
//! Decision (TM-DOS-142, as in bashkit's own `grow_stack.rs`): an overflow
//! ends the process, with every tenant in it. A command that runs others (a
//! pull that merges, a rebase that commits) nests large polls, and in a debug
//! build they alone take most of the 2 MiB of a worker thread. So where one
//! command starts, and where it runs another, a poll that finds too little
//! room goes on in a new segment.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// What one command needs at most until the next [`roomy`]. Debug builds
/// keep each temporary value on the stack; `merge` was measured at 0.9 MiB.
#[cfg(not(target_family = "wasm"))]
const ROOM: usize = if cfg!(debug_assertions) {
    1536 * 1024
} else {
    512 * 1024
};

#[cfg(not(target_family = "wasm"))]
const SEGMENT: usize = 4 * 1024 * 1024;

pub(crate) struct Roomy<F>(Pin<Box<F>>);

/// Takes a closure, so that the future is never on the caller's stack.
#[inline(never)]
pub(crate) fn roomy<F: Future>(make: impl FnOnce() -> F) -> Roomy<F> {
    Roomy(Box::pin(make()))
}

impl<F: Future> Future for Roomy<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let inner = self.0.as_mut();
        #[cfg(not(target_family = "wasm"))]
        {
            stacker::maybe_grow(ROOM, SEGMENT, || inner.poll(cx))
        }
        // There is no other stack to go to.
        #[cfg(target_family = "wasm")]
        {
            inner.poll(cx)
        }
    }
}
