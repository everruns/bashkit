//! The shell's stdin, as an open file description.
//!
//! Important decision: like fd 0 after `fork`, every context that inherits
//! the stdin (a function, `eval`, a child shell, the first stage of a
//! pipeline forked off a loop body) holds the *same* source, so what any of
//! them reads is gone for all. Two earlier models lost or repeated input
//! here: a stage forked with a copy of the buffered part gave its bytes back
//! to the parent, and one that drained the shared pipe took the rest of the
//! loop's input with it (#3200).
//!
//! The source has two parts: bytes already `buffered`, followed by `pipe`,
//! the rest of a streaming pipe. They are always replaced together: a body
//! with an input of its own must not fall through to the enclosing pipe once
//! its own input ends (#3142).

use std::sync::{Arc, Mutex, MutexGuard};

use super::pipe::Pipe;
use super::{DemandMeter, StdinDemand};
use crate::StreamData;
use crate::parser::{Command, CompoundCommand, Redirect, RedirectKind};

#[derive(Default)]
pub(super) struct Source {
    /// `None`: no input was ever given (not the same as an empty one).
    pub(super) buffered: Option<StreamData>,
    pub(super) pipe: Option<Arc<Pipe>>,
    /// The input is a file: a reader that stops early puts its position back.
    /// On a pipe the rest of the block it read is lost (`ShellStdin::used_up`).
    seekable: bool,
}

/// A handle on a stdin source; clones share it.
#[derive(Clone, Default)]
pub(crate) struct ShellStdin(Arc<Mutex<Source>>);

/// Whether a background job reads its shell's stdin or gets an empty one.
///
/// Important decision: this follows bash's `stdin_redir` flag, not a rule one
/// would make up. Without job control `cmd &` reads `/dev/null`, unless
/// something around it gave the shell an input: a control structure with a
/// redirect of fd 0, `( ) < f`, a later pipeline stage, a coproc body. The
/// flag is sticky: a control structure with redirects sets or clears it, and
/// it keeps that value afterwards (`{ :; } 2>&1; cat &` reads nothing). Only
/// `( )` gives the old value back. Functions, `eval` and `source` pass the
/// caller's on, also when they have an input redirect themselves; a child
/// `bash` starts without.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum JobStdin {
    #[default]
    Empty,
    Given,
    /// The next command is `( )` as a later pipeline stage: `Given` inside.
    SubshellStage,
}

impl JobStdin {
    /// In a pipeline stage that reads a pipe.
    pub(super) fn of_stage(command: &Command) -> Self {
        match command {
            Command::Compound(CompoundCommand::Subshell(_), _) => Self::SubshellStage,
            _ => Self::Given,
        }
    }

    pub(super) fn of_redirects(redirects: &[Redirect]) -> Self {
        let stdin = redirects.iter().any(|r| {
            r.fd_var.is_none()
                && matches!(r.fd, None | Some(0))
                && matches!(
                    r.kind,
                    RedirectKind::Input
                        | RedirectKind::ReadWrite
                        | RedirectKind::HereDoc
                        | RedirectKind::HereDocStrip
                        | RedirectKind::HereString
                        | RedirectKind::DupInput
                )
        });
        if stdin { Self::Given } else { Self::Empty }
    }
}

impl ShellStdin {
    pub(super) fn new(mut buffered: Option<StreamData>, pipe: Option<Arc<Pipe>>) -> Self {
        let seekable = buffered.as_mut().is_some_and(StreamData::take_seekable);
        Self(Arc::new(Mutex::new(Source {
            buffered,
            pipe,
            seekable,
        })))
    }

    /// How much of `len` bytes is gone after a tool that reads `block` bytes
    /// at a time used `used` of them: from a pipe, all of its last block
    /// (#3302). A tool without a block reads no further than it needs.
    pub(super) fn used_up(&self, used: usize, len: usize, block: Option<usize>) -> usize {
        match block {
            Some(block) if !self.lock().seekable => used.next_multiple_of(block).min(len),
            _ => used,
        }
    }

    /// Never held across an await.
    pub(super) fn lock(&self) -> MutexGuard<'_, Source> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(super) fn is_buffered(&self) -> bool {
        self.lock().buffered.is_some()
    }

    /// Whether a reader would get something, if only the end, without a wait.
    pub(super) fn is_ready(&self) -> bool {
        let source = self.lock();
        source.buffered.as_ref().is_some_and(|b| !b.is_empty())
            || source.pipe.as_ref().is_none_or(|pipe| pipe.is_readable())
    }

    /// Drop up to `len` bytes that a write to the same descriptor replaced.
    /// Returns how many were left before, and how many were dropped.
    pub(super) fn skip(&self, len: u64) -> (u64, u64) {
        let mut source = self.lock();
        let Some(buffered) = source.buffered.as_mut() else {
            return (0, 0);
        };
        let left = buffered.len();
        let skipped = left.min(usize::try_from(len).unwrap_or(usize::MAX));
        buffered.consume_front(skipped);
        (left as u64, skipped as u64)
    }

    pub(super) fn pipe(&self) -> Option<Arc<Pipe>> {
        self.lock().pipe.clone()
    }

    /// What is buffered, as the stdin of a command that inherits this one.
    /// The view is recognized by `hands_down` wherever it is passed on.
    pub(super) fn view(&self) -> Option<StreamData> {
        self.lock().buffered.as_ref().map(|data| {
            let mut view = data.clone();
            view.set_origin(self.id());
            view
        })
    }

    /// `view` for a command that runs others (`f`, `eval`, `env cmd`): also
    /// there when all the input is still in the pipe.
    pub(super) fn inherited(&self) -> Option<StreamData> {
        self.view().or_else(|| {
            self.lock().pipe.is_some().then(|| {
                let mut view = StreamData::new();
                view.set_origin(self.id());
                view
            })
        })
    }

    /// Whether `stdin` is this source handed down, not an input of its own.
    pub(super) fn hands_down(&self, stdin: &StreamData) -> bool {
        stdin.origin() == self.id()
    }

    pub(super) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The buffered part itself, leaving none (but an input, if it was one).
    pub(super) fn take_buffered(&self) -> StreamData {
        self.lock()
            .buffered
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub(super) fn buffered_len(&self) -> usize {
        self.lock().buffered.as_ref().map_or(0, StreamData::len)
    }

    /// Drop as much of the front as `used` says.
    pub(super) fn advance(&self, used: impl FnOnce(&[u8]) -> usize) {
        if let Some(data) = self.lock().buffered.as_mut() {
            let used = used(data.as_bytes());
            data.consume_front(used);
        }
    }

    pub(super) fn consume_front(&self, n: usize) {
        if let Some(data) = self.lock().buffered.as_mut() {
            data.consume_front(n);
        }
    }

    /// What `used` picks from the buffered part, taken off its front. `None`:
    /// no input was ever given.
    pub(super) fn take(&self, used: impl FnOnce(&[u8]) -> usize) -> Option<StreamData> {
        self.lock().buffered.as_mut().map(|data| {
            let used = used(data.as_bytes());
            if used >= data.len() {
                // All of it: hand the buffer over instead of a copy.
                // Its spare room would count against the live-bytes budget.
                let mut taken = std::mem::take(data).into_bytes();
                taken.shrink_to_fit();
                return taken.into();
            }
            let taken = data.prefix(used);
            data.consume_front(used);
            taken
        })
    }

    /// Before a command reads: buffer what it needs of the streaming pipe,
    /// one line for `read`, the requested lines/bytes for `head`, nothing for
    /// commands that never read stdin or only run others, and everything up
    /// to end of input otherwise. The pipe stays open for the next reader;
    /// its writer gets SIGPIPE when the stage around the readers ends.
    pub(super) async fn fill(&self, want: StdinDemand) {
        if want == StdinDemand::Nothing {
            return;
        }
        let Some(pipe) = self.pipe() else {
            return;
        };
        let mut filler = self.filler();
        let mut eof = false;
        let mut meter = DemandMeter::new(want);
        while !meter.satisfied(&filler.buf) {
            let chunk = if matches!(want, StdinDemand::All | StdinDemand::Bytes(_)) {
                pipe.read_some().await
            } else {
                pipe.read_line_chunk().await
            };
            if chunk.is_empty() {
                eof = true;
                break;
            }
            filler.buf.extend_from_slice(&chunk);
        }
        drop(filler);
        if eof || want == StdinDemand::All {
            self.lock().pipe = None;
        }
    }

    /// Take the buffered part to grow it from the pipe. Dropping the filler
    /// puts it back, also when the reading command is cancelled mid-read.
    pub(super) fn filler(&self) -> Filler<'_> {
        let buf = self.lock().buffered.take().unwrap_or_default().into_bytes();
        Filler { stdin: self, buf }
    }
}

pub(super) struct Filler<'a> {
    stdin: &'a ShellStdin,
    pub(super) buf: Vec<u8>,
}

impl Drop for Filler<'_> {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.buf);
        let mut source = self.stdin.lock();
        // Another holder may have filled the source meanwhile.
        if let Some(later) = source.buffered.take() {
            buf.extend_from_slice(later.as_bytes());
        }
        source.buffered = Some(buf.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_what_is_read() {
        let stdin = ShellStdin::new(Some("a\nb\n".into()), None);
        let child = stdin.clone();
        child.consume_front(2);
        assert_eq!(stdin.view().unwrap(), "b\n");
    }

    #[test]
    fn a_view_is_recognized_even_when_empty() {
        let stdin = ShellStdin::new(Some(StreamData::new()), None);
        let other = ShellStdin::new(Some(StreamData::new()), None);
        let view = stdin.view().unwrap();
        assert!(stdin.hands_down(&view.clone()));
        assert!(!other.hands_down(&view));
        assert!(!stdin.hands_down(&StreamData::new()));
    }

    #[test]
    fn two_fillers_keep_all_bytes() {
        let stdin = ShellStdin::new(Some("a".into()), None);
        let mut first = stdin.filler();
        let mut second = stdin.filler();
        first.buf.extend_from_slice(b"b");
        second.buf.extend_from_slice(b"c");
        drop(first);
        drop(second);
        assert_eq!(stdin.view().unwrap().as_bytes().len(), 3);
    }

    #[test]
    fn a_dropped_filler_keeps_the_bytes() {
        let stdin = ShellStdin::new(Some("a".into()), None);
        let mut filler = stdin.filler();
        filler.buf.extend_from_slice(b"b\n");
        drop(filler);
        assert_eq!(stdin.view().unwrap(), "ab\n");
    }
}
