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
use crate::StreamData;

#[derive(Default)]
pub(super) struct Source {
    /// `None`: no input was ever given (not the same as an empty one).
    pub(super) buffered: Option<StreamData>,
    pub(super) pipe: Option<Arc<Pipe>>,
}

/// A handle on a stdin source; clones share it.
#[derive(Clone, Default)]
pub(crate) struct ShellStdin(Arc<Mutex<Source>>);

impl ShellStdin {
    pub(super) fn new(buffered: Option<StreamData>, pipe: Option<Arc<Pipe>>) -> Self {
        Self(Arc::new(Mutex::new(Source { buffered, pipe })))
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

    pub(super) fn consume_front(&self, n: usize) {
        if let Some(data) = self.lock().buffered.as_mut() {
            data.consume_front(n);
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
        self.stdin.lock().buffered = Some(std::mem::take(&mut self.buf).into());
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
    fn a_dropped_filler_keeps_the_bytes() {
        let stdin = ShellStdin::new(Some("a".into()), None);
        let mut filler = stdin.filler();
        filler.buf.extend_from_slice(b"b\n");
        drop(filler);
        assert_eq!(stdin.view().unwrap(), "ab\n");
    }
}
