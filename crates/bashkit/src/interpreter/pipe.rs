//! In-process pipe between concurrent pipeline stages.
//!
//! Important decision: a pipe is a shared byte buffer, not a channel of
//! chunks. Live commands and output pumps use strict bounded writes; buffered
//! command paths can still append at command boundaries and wait at the next
//! command. The reading stage pulls bytes on demand.
//! Closing the read end makes the next append fail, which the writer turns
//! into SIGPIPE (exit 141), like a write to a pipe with no readers.
//!
//! Both ends are polled on the same task (see `execute_pipeline`), so there
//! are no threads: each side keeps one waker slot.

use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use crate::error::Result;
use crate::fs::{FileParts, PART_BYTES};

/// Bytes buffered before a writer waits.
///
/// Linux buffers 64 KiB, but every byte a producer runs ahead costs
/// commands from the execution budget: an endless `while :; do echo x; done`
/// would spend ~64K commands before `head` could stop it. 4 KiB (`PIPE_BUF`)
/// keeps that waste small; the only visible effect is that a finite
/// producer writing between 4 and 64 KiB into a reader that quits early
/// exits 141 where bash would usually exit 0.
pub(crate) const PIPE_CAPACITY: usize = 4 * 1024;

#[derive(Default)]
struct State {
    buf: Vec<u8>,
    /// Bytes at the start of `buf` already consumed.
    pos: usize,
    write_closed: bool,
    read_closed: bool,
    /// The read end closed with bytes still in the buffer.
    unread: bool,
    /// A write found the read end closed.
    broken: bool,
    /// The reader works on what it took and has not asked for more.
    busy: bool,
    read_waker: Option<Waker>,
    write_waker: Option<Waker>,
    /// Who waits in [`Pipe::settled`].
    settled_wakers: Vec<Waker>,
}

impl State {
    fn available(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn wake_reader(&mut self) {
        if let Some(w) = self.read_waker.take() {
            w.wake();
        }
    }

    fn wake_writer(&mut self) {
        if let Some(w) = self.write_waker.take() {
            w.wake();
        }
    }

    fn is_settled(&self) -> bool {
        self.read_closed || self.available() == 0 && !self.busy
    }

    fn wake_settled(&mut self) {
        if self.is_settled() {
            self.settled_wakers.drain(..).for_each(Waker::wake);
        }
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        self.busy = true;
        let end = self.pos + n.min(self.available());
        let out = self.buf[self.pos..end].to_vec();
        self.pos = end;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        self.wake_writer();
        out
    }
}

/// How far one read goes. The rest stays in the pipe for the next reader.
#[derive(Clone, Copy)]
pub(crate) enum ReadSize {
    /// All there is.
    Any,
    /// No further than the next byte of this value.
    Until(u8),
    UpTo(usize),
}

/// A read on its way, which gives the file back when it is done.
type FileRead =
    std::pin::Pin<Box<dyn std::future::Future<Output = (FileParts, Result<Vec<u8>>)> + Send>>;

/// What fills a pipe that is a file ([`Pipe::of_file`]).
enum FileSide {
    Idle(FileParts),
    Reading(FileRead),
    /// At the end, or it could not be read further.
    Done(Option<crate::Error>),
}

type DirectWrite = Box<dyn Fn(&[u8]) + Send + Sync>;

/// Takes the bytes of a [`Pipe`] at once, in the write itself.
struct Direct {
    write: DirectWrite,
    /// Bytes still accepted; the rest is dropped (an output limit).
    room: AtomicUsize,
    /// Bytes written since the writer last gave way.
    since_yield: AtomicUsize,
    cut: AtomicBool,
}

impl Direct {
    fn deliver(&self, data: &[u8]) {
        // One task writes at a time (see the module comment).
        let room = self.room.load(Ordering::Relaxed);
        let taken = data.len().min(room);
        self.room.store(room - taken, Ordering::Relaxed);
        if taken < data.len() {
            self.cut.store(true, Ordering::Relaxed);
        }
        if taken > 0 {
            (self.write)(&data[..taken]);
        }
    }

    /// Whether the writer should let others run. No reader ever holds it up,
    /// so `yes` would keep its thread and Ctrl-C would never arrive.
    fn yield_due(&self, written: usize) -> bool {
        let since = self.since_yield.fetch_add(written, Ordering::Relaxed) + written;
        if since >= PIPE_CAPACITY {
            self.since_yield.store(0, Ordering::Relaxed);
        }
        since >= PIPE_CAPACITY
    }
}

/// Shared pipe state; ends are tracked with [`WriteEnd`] / [`ReadEnd`].
#[derive(Default)]
pub(crate) struct Pipe {
    state: Mutex<State>,
    file: Option<Mutex<FileSide>>,
    direct: Option<Direct>,
    /// Its reader is done with everything before a write here goes ahead.
    before: std::sync::OnceLock<std::sync::Weak<Pipe>>,
    _metadata_storage: Option<crate::limits::ExecutionBudgetLease>,
}

impl Pipe {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A pipe with no reader and no buffer: every write calls `write` before
    /// it returns, for the first `max_bytes` bytes. For a device that other
    /// code writes to as well, where buffered bytes would arrive out of order.
    #[cfg(feature = "terminal")]
    pub(crate) fn direct(
        max_bytes: usize,
        write: impl Fn(&[u8]) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            direct: Some(Direct {
                write: Box::new(write),
                room: AtomicUsize::new(max_bytes),
                since_yield: AtomicUsize::new(0),
                cut: AtomicBool::new(false),
            }),
            ..Self::default()
        })
    }

    /// A direct pipe dropped bytes past its limit.
    #[cfg(feature = "terminal")]
    pub(crate) fn is_cut(&self) -> bool {
        self.direct
            .as_ref()
            .is_some_and(|direct| direct.cut.load(Ordering::Relaxed))
    }

    /// Construction storage follows the pipe itself, including a final-stage
    /// reference that survives until cancelled-request state is reconciled.
    pub(crate) fn new_admitted(
        budget: &crate::limits::ExecutionBudget,
    ) -> crate::error::Result<Arc<Self>> {
        let storage = budget.lease_bytes(
            std::mem::size_of::<Self>() + 2 * std::mem::size_of::<usize>() + PIPE_CAPACITY,
        )?;
        Ok(Arc::new(Self {
            state: Mutex::new(State {
                buf: Vec::with_capacity(PIPE_CAPACITY),
                ..Default::default()
            }),
            _metadata_storage: Some(storage),
            ..Self::default()
        }))
    }

    /// A pipe whose writer is an open file: what is read from it is read from
    /// the file at that moment, a part at a time.
    ///
    /// Decision: everything that takes a stdin can take a pipe already, so a
    /// large file goes the same way. Nothing runs beside the reader; the read
    /// is kept here, so a reader that is dropped half-way loses no bytes.
    pub(crate) fn of_file(
        file: FileParts,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<Arc<Self>> {
        // The part held here, and the copy that a reader gets of it.
        let storage = budget.lease_bytes(std::mem::size_of::<Self>() + 2 * PART_BYTES)?;
        Ok(Arc::new(Self {
            file: Some(Mutex::new(FileSide::Idle(file))),
            _metadata_storage: Some(storage),
            ..Self::default()
        }))
    }

    pub(crate) fn is_file(&self) -> bool {
        self.file.is_some()
    }

    /// Bytes of the file that were not read yet, if it is still as large as
    /// when it was opened.
    pub(crate) fn file_rest(&self) -> Option<u64> {
        let side = self
            .file
            .as_ref()?
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match &*side {
            FileSide::Idle(parts) => Some(parts.size().saturating_sub(parts.pos)),
            _ => None,
        }
    }

    /// Why the file ended early, once.
    pub(crate) fn take_error(&self) -> Option<crate::Error> {
        let mut side = self
            .file
            .as_ref()?
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match &mut *side {
            FileSide::Done(error) => error.take(),
            _ => None,
        }
    }

    /// Get the next part of the file if all of the last one is read.
    fn poll_file(&self, file: &Mutex<FileSide>, cx: &mut Context<'_>) -> Poll<()> {
        let mut side = file.lock().unwrap_or_else(|e| e.into_inner());
        {
            let s = self.lock();
            if s.available() > 0 || s.write_closed {
                return Poll::Ready(());
            }
        }
        if let FileSide::Idle(_) = &*side
            && let FileSide::Idle(mut parts) = std::mem::replace(&mut *side, FileSide::Done(None))
        {
            *side = FileSide::Reading(Box::pin(async move {
                let part = parts.read(PART_BYTES).await;
                (parts, part)
            }));
        }
        let FileSide::Reading(read) = &mut *side else {
            return Poll::Ready(());
        };
        let (parts, part) = std::task::ready!(read.as_mut().poll(cx));
        let mut s = self.lock();
        *side = match part {
            Ok(part) if !part.is_empty() => {
                s.buf = part;
                s.pos = 0;
                FileSide::Idle(parts)
            }
            end => {
                s.write_closed = true;
                FileSide::Done(end.err())
            }
        };
        s.wake_reader();
        Poll::Ready(())
    }

    /// Two pipes whose readers see the writes of both in the order in which
    /// they were made: `echo a >&2; echo b`. Both must be read at all times.
    pub(crate) fn in_order(self: &Arc<Self>, other: &Arc<Self>) {
        let _ = self.before.set(Arc::downgrade(other));
        let _ = other.before.set(Arc::downgrade(self));
    }

    /// Wait until the reader is done with all that was written: it asks for
    /// more, or is gone.
    pub(crate) async fn settled(&self) {
        poll_fn(|cx| {
            let mut s = self.lock();
            if s.is_settled() {
                return Poll::Ready(());
            }
            s.settled_wakers.push(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// As [`settled`](Self::settled), without waiting.
    pub(crate) fn is_settled(&self) -> bool {
        self.lock().is_settled()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append `data`. Returns false (and marks the pipe broken) when nobody
    /// reads any more.
    pub(crate) fn write(&self, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        if let Some(direct) = &self.direct {
            direct.deliver(data);
            return true;
        }
        let mut s = self.lock();
        if s.read_closed {
            s.broken = true;
            return false;
        }
        s.buf.extend_from_slice(data);
        s.wake_reader();
        true
    }

    /// Strictly bounded writes for live command I/O. A large caller buffer
    /// never becomes a large queued buffer, and reader close wakes the writer.
    pub(crate) async fn write_bounded(&self, mut data: &[u8]) -> std::io::Result<()> {
        if let Some(direct) = &self.direct {
            for chunk in data.chunks(PIPE_CAPACITY) {
                direct.deliver(chunk);
                if direct.yield_due(chunk.len()) {
                    crate::execution::yield_once().await;
                }
            }
            return Ok(());
        }
        if !data.is_empty()
            && let Some(before) = self.before.get().and_then(std::sync::Weak::upgrade)
        {
            before.settled().await;
        }
        while !data.is_empty() {
            let written = poll_fn(|cx| {
                let mut s = self.lock();
                if s.read_closed {
                    s.broken = true;
                    return Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)));
                }
                let room = PIPE_CAPACITY.saturating_sub(s.available());
                if room == 0 {
                    s.write_waker = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                if s.pos > 0 {
                    let pos = s.pos;
                    s.buf.drain(..pos);
                    s.pos = 0;
                }
                let n = data.len().min(room);
                s.buf.extend_from_slice(&data[..n]);
                s.wake_reader();
                Poll::Ready(Ok(n))
            })
            .await?;
            data = &data[written..];
        }
        Ok(())
    }

    /// A write hit a closed read end.
    pub(crate) fn is_broken(&self) -> bool {
        self.lock().broken
    }

    /// The read end is closed: a write would hit it.
    pub(crate) fn has_no_reader(&self) -> bool {
        self.lock().read_closed
    }

    /// Wait until the buffer has room or the reader is gone.
    pub(crate) async fn writable(&self) {
        poll_fn(|cx: &mut Context<'_>| {
            let mut s = self.lock();
            if s.read_closed || s.available() < PIPE_CAPACITY {
                Poll::Ready(())
            } else {
                s.write_waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    pub(crate) fn close_write(&self) {
        let mut s = self.lock();
        s.write_closed = true;
        s.wake_reader();
    }

    pub(crate) fn close_read(&self) {
        let mut s = self.lock();
        s.unread |= s.available() > 0;
        s.read_closed = true;
        s.buf.clear();
        s.pos = 0;
        s.wake_settled();
        s.wake_writer();
    }

    /// What is buffered now, without waiting.
    pub(crate) fn take_all(&self) -> Vec<u8> {
        self.lock().take(usize::MAX)
    }

    /// Wait until nobody reads any more. For the writing side: it shares the
    /// writer's waker slot, so do not wait here and in a write at once.
    pub(crate) async fn read_closed(&self) {
        poll_fn(|cx: &mut Context<'_>| {
            let mut s = self.lock();
            if s.read_closed {
                Poll::Ready(())
            } else {
                s.write_waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    /// Wait until the reader took all that was written; `false` when it
    /// closed the pipe with some of it unread. For the writing side, as
    /// [`read_closed`](Self::read_closed).
    #[cfg(feature = "mcpfs")]
    pub(crate) async fn taken(&self) -> bool {
        poll_fn(|cx: &mut Context<'_>| {
            let mut s = self.lock();
            if s.unread {
                Poll::Ready(false)
            } else if s.available() == 0 {
                Poll::Ready(true)
            } else {
                s.write_waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    /// Whether data or the end of input is there.
    pub(crate) fn is_readable(&self) -> bool {
        // A file never makes its reader wait for someone else.
        if self.is_file() {
            return true;
        }
        let s = self.lock();
        s.available() > 0 || s.write_closed
    }

    /// Wait for data or end of input; returns the available bytes, empty at
    /// end of input.
    pub(crate) async fn read_some(&self) -> Vec<u8> {
        self.read_chunk(ReadSize::Any).await
    }

    /// Like [`read_some`](Self::read_some), but stops after the first
    /// newline, leaving the rest in the pipe (and the writer paused).
    pub(crate) async fn read_line_chunk(&self) -> Vec<u8> {
        self.read_chunk(ReadSize::Until(b'\n')).await
    }

    pub(crate) async fn read_chunk(&self, size: ReadSize) -> Vec<u8> {
        poll_fn(|cx: &mut Context<'_>| self.poll_chunk(cx, size)).await
    }

    /// See [`read_some`](Self::read_some). Empty at the end of input.
    pub(crate) fn poll_some(&self, cx: &mut Context<'_>) -> Poll<Vec<u8>> {
        self.poll_chunk(cx, ReadSize::Any)
    }

    fn poll_chunk(&self, cx: &mut Context<'_>, size: ReadSize) -> Poll<Vec<u8>> {
        if let Some(file) = &self.file
            && !matches!(size, ReadSize::UpTo(0))
        {
            std::task::ready!(self.poll_file(file, cx));
        }
        let mut s = self.lock();
        let mut n = s.available();
        match size {
            ReadSize::Any => {}
            ReadSize::Until(end) => {
                if let Some(i) = s.buf[s.pos..].iter().position(|&b| b == end) {
                    n = i + 1;
                }
            }
            ReadSize::UpTo(0) => return Poll::Ready(Vec::new()),
            ReadSize::UpTo(most) => n = n.min(most),
        }
        if n > 0 {
            Poll::Ready(s.take(n))
        } else if s.write_closed {
            Poll::Ready(Vec::new())
        } else {
            s.read_waker = Some(cx.waker().clone());
            s.busy = false;
            s.wake_settled();
            Poll::Pending
        }
    }

    /// Read everything until the writer closes.
    #[cfg(test)]
    pub(crate) async fn read_to_end(&self) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let chunk = self.read_some().await;
            if chunk.is_empty() {
                return out;
            }
            out.extend_from_slice(&chunk);
        }
    }
}

/// Write end owned by a producing stage; closes on drop so the reader sees
/// end of input even if the stage is cancelled.
pub(crate) struct WriteEnd(pub(crate) Arc<Pipe>);

impl Drop for WriteEnd {
    fn drop(&mut self) {
        self.0.close_write();
    }
}

/// Read end owned by a consuming stage; closes on drop so the writer gets
/// SIGPIPE on its next write.
pub(crate) struct ReadEnd(pub(crate) Arc<Pipe>);

impl Drop for ReadEnd {
    fn drop(&mut self) {
        self.0.close_read();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    #[tokio::test]
    async fn live_writes_are_bounded_and_reader_close_wakes_writer() {
        let pipe = Pipe::new();
        let data = vec![0u8; PIPE_CAPACITY * 8];
        let mut write = Box::pin(pipe.write_bounded(&data));
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        assert!(write.as_mut().poll(&mut cx).is_pending());
        assert_eq!(pipe.lock().available(), PIPE_CAPACITY);
        assert_eq!(pipe.lock().buf.capacity(), PIPE_CAPACITY);
        let _ = pipe.read_some().await;
        assert!(write.as_mut().poll(&mut cx).is_pending());
        assert_eq!(pipe.lock().available(), PIPE_CAPACITY);
        drop(ReadEnd(pipe.clone()));
        assert!(
            matches!(write.as_mut().poll(&mut cx), Poll::Ready(Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe)
        );
    }

    #[cfg(feature = "terminal")]
    #[tokio::test]
    async fn direct_writes_arrive_at_once_up_to_the_limit_and_give_way() {
        let seen: Arc<Mutex<Vec<u8>>> = Arc::default();
        let sink = Arc::clone(&seen);
        let pipe = Pipe::direct(PIPE_CAPACITY + 3, move |bytes| {
            sink.lock().unwrap().extend_from_slice(bytes);
        });
        assert!(pipe.write(b"ab"));
        assert_eq!(*seen.lock().unwrap(), b"ab");
        assert!(!pipe.is_cut());

        let data = vec![b'x'; PIPE_CAPACITY * 4];
        let mut write = Box::pin(pipe.write_bounded(&data));
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        for _ in 0..4 {
            assert!(write.as_mut().poll(&mut cx).is_pending());
        }
        assert!(write.as_mut().poll(&mut cx).is_ready());
        assert_eq!(seen.lock().unwrap().len(), PIPE_CAPACITY + 3);
        assert!(pipe.is_cut());
    }

    #[tokio::test]
    async fn read_sees_writes_then_eof() {
        let p = Pipe::new();
        assert!(p.write(b"ab"));
        assert!(p.write(b"c"));
        p.close_write();
        assert_eq!(p.read_to_end().await, b"abc");
        assert!(p.read_some().await.is_empty());
    }

    #[tokio::test]
    async fn line_reads_leave_the_rest() {
        let p = Pipe::new();
        p.write(b"a\nb\nc");
        p.close_write();
        assert_eq!(p.read_line_chunk().await, b"a\n");
        assert_eq!(p.read_line_chunk().await, b"b\n");
        assert_eq!(p.read_line_chunk().await, b"c");
        assert!(p.read_line_chunk().await.is_empty());
    }

    #[tokio::test]
    async fn write_after_reader_closed_breaks() {
        let p = Pipe::new();
        assert!(p.write(b"x"));
        drop(ReadEnd(Arc::clone(&p)));
        assert!(!p.is_broken());
        assert!(!p.write(b"y"));
        assert!(p.is_broken());
        // An empty write is not a write.
        assert!(p.write(b""));
    }

    #[cfg(feature = "mcpfs")]
    #[tokio::test]
    async fn the_writer_learns_whether_its_output_was_read() {
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let p = Pipe::new();
        p.write(b"a\nb\n");
        let mut taken = Box::pin(p.taken());
        assert!(taken.as_mut().poll(&mut cx).is_pending());
        p.read_line_chunk().await;
        assert!(taken.as_mut().poll(&mut cx).is_pending());
        p.read_line_chunk().await;
        assert!(taken.await);
        let mut closed = Box::pin(p.read_closed());
        assert!(closed.as_mut().poll(&mut cx).is_pending());
        p.write(b"c\n");
        drop(ReadEnd(Arc::clone(&p)));
        assert!(closed.as_mut().poll(&mut cx).is_ready());
        assert!(!p.taken().await);
    }

    #[tokio::test]
    async fn writer_waits_until_drained() {
        let p = Pipe::new();
        p.write(&vec![b'a'; PIPE_CAPACITY]);
        let mut wait = Box::pin(p.writable());
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        assert_eq!(p.read_some().await.len(), PIPE_CAPACITY);
        assert!(wait.as_mut().poll(&mut cx).is_ready());
    }
}
