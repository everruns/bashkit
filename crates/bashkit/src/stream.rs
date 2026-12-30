//! Byte-native shell stream values.
//!
//! Important decision: bytes are canonical. Text decoding only happens at an
//! explicit consumer boundary; invalid UTF-8 is never rewritten in transport.
//!
//! Important decision: the buffer is shared and read through a front cursor.
//! A shell's stdin is handed to every command of a loop body and advanced one
//! record per `read`; cloning the rest or rebuilding it per command made
//! `while read ...; done < file` quadratic (#3144). Clones share the buffer,
//! `consume_front` moves the cursor, and the first mutation of a shared or
//! advanced buffer compacts it (copy-on-write).
//!
//! Important decision: valid UTF-8 is stored once. The lossy text view is a
//! second copy only for bytes that are not valid UTF-8; for text (nearly all
//! shell data) the view borrows the bytes. A stream used to cost twice its
//! size, which is why a redirect from a process substitution was charged
//! four times its input against the live-intermediate budget (#3164).

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

/// Leases for a materialized stream's byte storage and cached text storage.
pub(crate) type StreamStorage = [Option<crate::limits::ExecutionBudgetLease>; 2];

/// Bytes and their lossy UTF-8 view, shared between clones.
///
/// `Utf8` holds bytes known to be valid UTF-8, which are their own view.
/// `Lossy` keeps a decoded copy next to bytes that may be invalid. The
/// direction is one way: `Utf8` implies valid, but `Lossy` bytes may turn out
/// valid (an append completing a scalar) and stay `Lossy`.
#[derive(Clone)]
enum Buffer {
    Utf8(String),
    Lossy { bytes: Vec<u8>, text: String },
}

impl Default for Buffer {
    fn default() -> Self {
        Buffer::Utf8(String::new())
    }
}

/// Owned data carried by a shell byte stream.
#[derive(Default)]
pub struct StreamData {
    /// `None` is the empty stream (keeps `new` const and allocation free).
    buffer: Option<Arc<Buffer>>,
    /// Bytes of `buffer.bytes` already consumed.
    start: usize,
    /// Bytes of `buffer.text` already consumed (the lossy view of `start`).
    text_start: usize,
    storage: Option<Box<StreamStorage>>,
    truncated: bool,
    /// The shell stdin this is a view of (`ShellStdin::view`), 0 for none.
    origin: usize,
    // A closed fd 0 reports EBADF on read. Empty input reports EOF.
    closed_input: bool,
    /// Read from a file, so what a reader leaves can be given back.
    seekable: bool,
}

// Host-facing stream values can be cloned outside any request. Clones share
// the buffer.
impl Clone for StreamData {
    fn clone(&self) -> Self {
        Self {
            buffer: self.buffer.clone(),
            start: self.start,
            text_start: self.text_start,
            truncated: self.truncated,
            storage: None,
            origin: self.origin,
            closed_input: self.closed_input,
            seekable: self.seekable,
        }
    }
}

impl PartialEq for StreamData {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for StreamData {}

impl StreamData {
    fn from_buffer(buffer: Buffer) -> Self {
        Self {
            buffer: (!buffer.bytes().is_empty() || !buffer.text().is_empty())
                .then(|| Arc::new(buffer)),
            ..Self::new()
        }
    }

    /// Bytes with their lossy view; `None` when `bytes` are valid UTF-8.
    fn from_parts(bytes: Vec<u8>, text: Option<String>) -> Self {
        Self::from_buffer(Buffer::from_parts(bytes, text))
    }

    /// Take the live buffer out, copying only when it is shared or partly
    /// consumed.
    fn take_buffer(&mut self) -> Buffer {
        let start = std::mem::take(&mut self.start);
        let text_start = std::mem::take(&mut self.text_start);
        let Some(buffer) = self.buffer.take() else {
            return Buffer::default();
        };
        if start == 0 && text_start == 0 {
            return Arc::try_unwrap(buffer).unwrap_or_else(|shared| (*shared).clone());
        }
        match &*buffer {
            Buffer::Utf8(s) => Buffer::Utf8(s[start..].to_owned()),
            Buffer::Lossy { bytes, text } => Buffer::Lossy {
                bytes: bytes[start..].to_vec(),
                text: text[text_start..].to_owned(),
            },
        }
    }

    /// Mutable access to an unshared, unconsumed buffer.
    fn buffer_mut(&mut self) -> &mut Buffer {
        if self.start > 0 || self.text_start > 0 {
            self.buffer = Some(Arc::new(self.take_buffer()));
        }
        Arc::make_mut(self.buffer.get_or_insert_with(Default::default))
    }

    fn text_view(&self) -> &str {
        self.buffer
            .as_deref()
            .map_or("", |b| &b.text()[self.text_start..])
    }

    fn capacities(&self) -> (usize, usize) {
        self.buffer.as_deref().map_or((0, 0), |b| match b {
            Buffer::Utf8(s) => (s.capacity(), 0),
            Buffer::Lossy { bytes, text } => (bytes.capacity(), text.capacity()),
        })
    }

    /// Give back what doubling growth left unused (#3215): a command's output
    /// buffer can be almost twice its content, and is held, and charged, for
    /// as long as the output is. A shared buffer stays as it is.
    fn trim_spare_capacity(&mut self) {
        const WORTH_IT: usize = 16 * 1024;
        match self.buffer.as_mut().and_then(Arc::get_mut) {
            Some(Buffer::Utf8(s)) if s.capacity() - s.len() > WORTH_IT => s.shrink_to_fit(),
            Some(Buffer::Lossy { bytes, text }) => {
                if bytes.capacity() - bytes.len() > WORTH_IT {
                    bytes.shrink_to_fit();
                }
                if text.capacity() - text.len() > WORTH_IT {
                    text.shrink_to_fit();
                }
            }
            _ => {}
        }
    }

    /// Decode a VFS buffer whose byte capacity is already leased by its caller.
    pub(crate) fn from_admitted_bytes(
        bytes: Vec<u8>,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<(Self, Option<crate::limits::ExecutionBudgetLease>), crate::limits::LimitExceeded>
    {
        budget.consume_work(1 + bytes.len().div_ceil(1024) as u64)?;
        let bytes = match String::from_utf8(bytes) {
            // Valid text is its own view: nothing more to decode or lease.
            // Aggregate input still counts the text view, as it always has:
            // that ceiling meters work done, the live one memory held.
            Ok(text) => {
                budget.consume_input(text.len())?;
                return Ok((Self::from_buffer(Buffer::Utf8(text)), None));
            }
            Err(invalid) => invalid.into_bytes(),
        };
        let mut text = crate::limits::BudgetedString::new(Some(budget))?;
        for chunk in bytes.utf8_chunks() {
            budget.consume_input(chunk.valid().len())?;
            text.try_push_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                budget.consume_input('\u{fffd}'.len_utf8())?;
                text.try_push('\u{fffd}')?;
            }
        }
        let (text, storage) = text.into_parts();
        Ok((Self::from_parts(bytes, Some(text)), storage))
    }

    /// Whether the live bytes are stored as valid UTF-8 (their own view).
    fn is_utf8(&self) -> bool {
        self.buffer
            .as_deref()
            .is_none_or(|b| matches!(b, Buffer::Utf8(_)))
    }

    /// Convert admitted text to the byte/text stream without an uncharged copy.
    pub(crate) fn from_budgeted_string(
        text: crate::limits::BudgetedString,
        budget: Option<&crate::limits::ExecutionBudget>,
    ) -> Result<(Self, StreamStorage), crate::limits::LimitExceeded> {
        if let Some(budget) = budget {
            budget.consume_work(1 + text.len().div_ceil(1024) as u64)?;
        }
        // Text is valid UTF-8: its storage (and lease) becomes the bytes.
        let (text, storage) = text.into_parts();
        Ok((Self::from_buffer(Buffer::Utf8(text)), [storage, None]))
    }

    /// Materialize cached text without releasing the byte buffer's lease or
    /// allocating a temporary lossy string outside the request budget.
    // THREAT[TM-DOS-103]: both representations must be admitted before growth.
    pub(crate) fn from_budgeted_bytes(
        bytes: crate::limits::BudgetedBytes,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<(Self, StreamStorage), crate::limits::LimitExceeded> {
        budget.consume_work(1 + bytes.len().div_ceil(1024) as u64)?;
        if std::str::from_utf8(&bytes).is_ok() {
            let (bytes, byte_storage) = bytes.into_parts();
            return Ok((Self::from_parts(bytes, None), [byte_storage, None]));
        }
        let mut text = crate::limits::BudgetedString::new(Some(budget))?;
        for chunk in bytes.utf8_chunks() {
            text.try_push_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                text.try_push('\u{fffd}')?;
            }
        }
        let (bytes, byte_storage) = bytes.into_parts();
        let (text, text_storage) = text.into_parts();
        Ok((
            Self::from_parts(bytes, Some(text)),
            [byte_storage, text_storage],
        ))
    }

    pub const fn new() -> Self {
        Self {
            buffer: None,
            start: 0,
            text_start: 0,
            storage: None,
            truncated: false,
            origin: 0,
            closed_input: false,
            seekable: false,
        }
    }
    pub(crate) fn closed_stdin() -> Self {
        Self {
            closed_input: true,
            ..Self::new()
        }
    }

    pub(crate) fn is_closed_stdin(&self) -> bool {
        self.closed_input
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.buffer
            .as_deref()
            .map_or(&[][..], |b| &b.bytes()[self.start..])
    }
    pub fn into_bytes(mut self) -> Vec<u8> {
        self.take_buffer().into_bytes()
    }
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(self.as_bytes())
    }
    pub fn text_lossy(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.text_view())
    }
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }
    pub(crate) fn origin(&self) -> usize {
        self.origin
    }
    pub(crate) fn set_origin(&mut self, origin: usize) {
        self.origin = origin;
    }
    pub(crate) fn marked_seekable(mut self) -> Self {
        self.seekable = true;
        self
    }
    /// Whether this input came from a file. Its owner keeps the answer: a
    /// command that passes the data on writes to a pipe.
    pub(crate) fn take_seekable(&mut self) -> bool {
        std::mem::take(&mut self.seekable)
    }
    pub(crate) fn was_truncated(&self) -> bool {
        self.truncated
    }

    /// Whether `self` is a clone of `other` (the same shared buffer at the
    /// same position), not merely equal bytes. Empty streams share nothing.
    #[cfg(test)]
    pub(crate) fn is_view_of(&self, other: &Self) -> bool {
        match (&self.buffer, &other.buffer) {
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b) && self.start == other.start && self.len() == other.len()
            }
            _ => false,
        }
    }

    /// Drop the first `n` bytes in O(`n`): the shared buffer stays and only
    /// the cursor moves. Used for the shell's stdin as `read` takes records.
    pub(crate) fn consume_front(&mut self, n: usize) {
        let n = n.min(self.len());
        if n == 0 {
            return;
        }
        if n == self.len() {
            *self = Self {
                truncated: self.truncated,
                ..Self::new()
            };
            return;
        }
        // The cached lossy text advances in step unless a scalar spans the
        // cut (then the rest is decoded again, bounded by what is left).
        let live = self.as_bytes();
        if lossy_decode_changes_at_boundary(live, n) {
            let rest = live[n..].to_vec();
            let truncated = self.truncated;
            *self = Self::from(rest);
            self.truncated = truncated;
            return;
        }
        let text_len = String::from_utf8_lossy(&live[..n]).len();
        self.start += n;
        self.text_start += text_len;
        // Release the consumed prefix once it outweighs what is left, so a
        // long-lived stdin does not pin memory it no longer serves. The copy
        // is at most the consumed size, so the total stays linear.
        if let Some(buffer) = self.buffer.as_deref()
            && self.start > 4096
            && self.start > buffer.bytes().len() - self.start
        {
            let mut storage = self.storage.take();
            let truncated = self.truncated;
            let buffer = self.take_buffer();
            *self = Self::from_buffer(buffer);
            self.truncated = truncated;
            // The rest is a smaller copy: keep what that one needs.
            if let Some([raw, text]) = storage.as_deref_mut() {
                let (raw_len, text_len) = self.capacities();
                for (lease, len) in [(raw, raw_len), (text, text_len)] {
                    if let Some(lease) = lease {
                        lease.release_down_to(len);
                    }
                }
            }
            self.storage = storage;
        }
    }

    /// Keep `storage` (the leases for this stream's buffers) with the stream,
    /// released when it drops. Clones do not carry it.
    pub(crate) fn with_storage(mut self, storage: StreamStorage) -> Self {
        self.storage = Some(Box::new(storage));
        self
    }

    /// The bytes and their lease, if nothing else holds this buffer.
    pub(crate) fn into_sole_bytes(
        mut self,
    ) -> Result<(Vec<u8>, Option<crate::limits::ExecutionBudgetLease>), Self> {
        let Some(buffer) = self.buffer.take() else {
            return Ok((Vec::new(), None));
        };
        match Arc::try_unwrap(buffer) {
            Ok(buffer) => {
                let mut bytes = buffer.into_bytes();
                bytes.drain(..self.start);
                let lease = self.storage.take().and_then(|storage| {
                    let [raw, _text] = *storage;
                    raw
                });
                Ok((bytes, lease))
            }
            Err(shared) => {
                self.buffer = Some(shared);
                Err(self)
            }
        }
    }

    pub(crate) fn admit_storage(
        &mut self,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<(), crate::limits::LimitExceeded> {
        if self.storage.is_none() && !self.is_empty() {
            self.trim_spare_capacity();
            let (bytes, text) = self.capacities();
            self.storage = Some(Box::new([
                Some(budget.lease_bytes(bytes)?),
                Some(budget.lease_bytes(text)?),
            ]));
        }
        Ok(())
    }

    /// Admit both retained representations before growing a compound result.
    ///
    /// The capture limit counts raw bytes. The matching lossy view may take
    /// more space for invalid UTF-8 and charges its full capacity to the budget.
    // THREAT[TM-DOS-103]: retain the capacity leases as the stream moves out of
    // its accumulator. Only captured output gets a byte ceiling, since shell
    // consumers such as redirects must receive the original bytes.
    pub(crate) fn try_append(
        &mut self,
        other: &Self,
        limit: usize,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<bool, crate::limits::LimitExceeded> {
        use crate::limits::{BudgetedBytes, BudgetedString};

        let added = other.len().min(limit.saturating_sub(self.len()));
        self.truncated |= added < other.len() || other.truncated;
        if added == 0 {
            return Ok(self.truncated);
        }

        let boundary = self.len();
        let mut storage = self
            .storage
            .take()
            .unwrap_or_else(|| Box::new([None, None]));
        let [raw_lease, text_lease] = std::mem::take(&mut *storage);
        let appended = &other.as_bytes()[..added];
        let (own_bytes, cached) = match (self.take_buffer(), std::str::from_utf8(appended)) {
            (Buffer::Utf8(text), Ok(more)) => {
                // Valid text after valid text: still its own view, grown in
                // place without decoding what is already there.
                drop(text_lease);
                let mut text = BudgetedString::adopt(text, raw_lease, budget)?;
                text.try_push_str_with_limit(more, limit)?;
                let (text, lease) = text.into_parts();
                self.buffer = Self::from_buffer(Buffer::Utf8(text)).buffer;
                *storage = [lease, None];
                self.storage = Some(storage);
                return Ok(self.truncated);
            }
            (Buffer::Utf8(text), Err(_)) => (text.into_bytes(), None),
            (Buffer::Lossy { bytes, text }, _) => (bytes, Some(text)),
        };
        let mut bytes = BudgetedBytes::adopt(own_bytes, raw_lease, budget)?;
        bytes.try_extend_from_slice_with_limit(appended, limit)?;
        // The first invalid byte (one decode of the whole buffer, once) or a
        // scalar spanning the join needs a fresh view.
        if cached.is_none() || lossy_decode_changes_at_boundary(&bytes, boundary) {
            drop(text_lease);
            let (stream, leases) = Self::from_budgeted_bytes(bytes, budget)?;
            self.buffer = stream.buffer;
            *storage = leases;
        } else {
            let mut text = BudgetedString::adopt(cached.unwrap_or_default(), text_lease, budget)?;
            if added == other.len() {
                text.try_push_str(other.text_view())?;
            } else {
                for chunk in other.as_bytes()[..added].utf8_chunks() {
                    text.try_push_str(chunk.valid())?;
                    if !chunk.invalid().is_empty() {
                        text.try_push('\u{fffd}')?;
                    }
                }
            }
            let (raw, raw_lease) = bytes.into_parts();
            let (cached, text_lease) = text.into_parts();
            self.buffer = Self::from_parts(raw, Some(cached)).buffer;
            *storage = [raw_lease, text_lease];
        }
        self.storage = Some(storage);
        Ok(self.truncated)
    }

    /// Move `other` behind what is held, without a second copy of it where
    /// possible: `other` is left empty.
    ///
    /// Important decision (#3203): every construct that collects a command's
    /// output (`{ }`, `if`, a loop, a function's trap, `2>&1`) goes through
    /// here. Copying instead charged the same bytes once per nesting level,
    /// so a group held half of what the budget allows and three levels a
    /// third. Taken over whole when nothing is held yet; a short head (`echo
    /// title; cat big`) moves in front of the longer tail.
    pub(crate) fn try_absorb(
        &mut self,
        other: &mut Self,
        limit: usize,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<bool, crate::limits::LimitExceeded> {
        let mut other = std::mem::take(other);
        if other.len() > limit.saturating_sub(self.len()) || other.start > 0 {
            return self.try_append(&other, limit, budget);
        }
        if other.is_empty() {
            self.truncated |= other.truncated;
            return Ok(self.truncated);
        }
        if self.is_empty() {
            other.truncated |= self.truncated;
            other.origin = 0;
            other.seekable = false;
            other.admit_storage(budget)?;
            *self = other;
            return Ok(self.truncated);
        }
        if self.len() < other.len()
            && self.is_utf8()
            && other.is_utf8()
            && other
                .buffer
                .as_ref()
                .is_some_and(|b| Arc::strong_count(b) == 1)
        {
            let lease = other.storage.take().and_then(|storage| {
                let [raw, _text] = *storage;
                raw
            });
            if let Buffer::Utf8(tail) = other.take_buffer() {
                let mut text = crate::limits::BudgetedString::adopt(tail, lease, budget)?;
                text.try_prepend(self.text_view())?;
                let (text, lease) = text.into_parts();
                let truncated = self.truncated | other.truncated;
                *self = Self::from_buffer(Buffer::Utf8(text)).with_storage([lease, None]);
                self.truncated = truncated;
                return Ok(truncated);
            }
        }
        self.try_append(&other, limit, budget)
    }

    /// Append ordinary stream values. Request accumulators use `try_append`.
    pub(crate) fn append(&mut self, other: &Self) {
        self.truncated |= other.truncated;
        if other.is_empty() {
            return;
        }
        self.storage = None;
        let utf8 = other.is_utf8();
        self.buffer_mut()
            .extend(other.as_bytes(), utf8.then_some(other.text_view()));
    }
    pub(crate) fn append_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // Valid UTF-8 starts at a scalar boundary, so it cannot complete an
        // incomplete scalar at the end of the existing byte buffer.
        self.buffer_mut().extend(text.as_bytes(), Some(text));
    }
    pub(crate) fn push_str(&mut self, text: &str) {
        self.append_text(text);
    }
    pub(crate) fn push_byte(&mut self, byte: u8) {
        let mut utf8 = [0; 4];
        let text = byte
            .is_ascii()
            .then(|| char::from(byte).encode_utf8(&mut utf8) as &str);
        self.buffer_mut().extend(&[byte], text);
    }
    pub(crate) fn prefix(&self, limit: usize) -> Self {
        if self.closed_input {
            return self.clone();
        }
        let bytes = self.as_bytes();
        Self::from(bytes[..bytes.len().min(limit)].to_vec())
    }
    /// The bytes after the first `start`.
    pub(crate) fn suffix_from(&self, start: usize) -> Self {
        let bytes = self.as_bytes();
        Self::from(bytes[bytes.len().min(start)..].to_vec())
    }
    /// Shell variables cannot contain NUL. This is the command-substitution text boundary.
    pub(crate) fn into_command_substitution_text(mut self) -> String {
        if self.is_utf8()
            && !self.as_bytes().contains(&0)
            && let Buffer::Utf8(text) = self.take_buffer()
        {
            return text;
        }
        self.command_substitution_text()
    }

    /// See `into_command_substitution_text`.
    pub(crate) fn command_substitution_text(&self) -> String {
        let bytes: Vec<u8> = self
            .as_bytes()
            .iter()
            .copied()
            .filter(|byte| *byte != 0)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Buffer {
    /// `text` is the lossy view of `bytes`, or `None` when they are valid.
    fn from_parts(bytes: Vec<u8>, text: Option<String>) -> Self {
        match text {
            Some(text) => Buffer::Lossy { bytes, text },
            None => match String::from_utf8(bytes) {
                Ok(text) => Buffer::Utf8(text),
                Err(invalid) => {
                    let bytes = invalid.into_bytes();
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    Buffer::Lossy { bytes, text }
                }
            },
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Buffer::Utf8(s) => s.as_bytes(),
            Buffer::Lossy { bytes, .. } => bytes,
        }
    }

    fn text(&self) -> &str {
        match self {
            Buffer::Utf8(s) => s,
            Buffer::Lossy { text, .. } => text,
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        match self {
            Buffer::Utf8(s) => s.into_bytes(),
            Buffer::Lossy { bytes, .. } => bytes,
        }
    }

    /// Append `more`; `valid` is `more` as text when it is valid UTF-8.
    fn extend(&mut self, more: &[u8], valid: Option<&str>) {
        if let Buffer::Utf8(s) = self {
            // Valid UTF-8 ends on a scalar boundary, so valid text appended
            // to it stays valid.
            if let Some(text) = valid {
                s.push_str(text);
                return;
            }
            let bytes = std::mem::take(s).into_bytes();
            let text = String::from_utf8(bytes.clone()).unwrap_or_default();
            *self = Buffer::Lossy { bytes, text };
        }
        let Buffer::Lossy { bytes, text } = self else {
            unreachable!("converted above")
        };
        let boundary = bytes.len();
        bytes.extend_from_slice(more);
        if lossy_decode_changes_at_boundary(bytes, boundary) {
            *text = String::from_utf8_lossy(bytes).into_owned();
        } else {
            text.push_str(&String::from_utf8_lossy(more));
        }
    }
}

fn lossy_decode_changes_at_boundary(bytes: &[u8], boundary: usize) -> bool {
    // A scalar can span the join only when the new chunk begins with a
    // continuation byte. Empty chunks and ordinary text need no decoding.
    if boundary == 0 || boundary == bytes.len() || bytes[boundary] & 0xc0 != 0x80 {
        return false;
    }
    let start = boundary.saturating_sub(3);
    let end = bytes.len().min(boundary.saturating_add(3));
    let mut split = String::from_utf8_lossy(&bytes[start..boundary]).into_owned();
    split.push_str(&String::from_utf8_lossy(&bytes[boundary..end]));
    split != String::from_utf8_lossy(&bytes[start..end])
}

impl fmt::Debug for StreamData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamData")
            .field("bytes", &self.as_bytes())
            .field("text", &self.text_view())
            .finish()
    }
}
impl fmt::Display for StreamData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text_lossy())
    }
}
impl From<Vec<u8>> for StreamData {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from_parts(bytes, None)
    }
}
impl From<String> for StreamData {
    fn from(text: String) -> Self {
        Self::from_buffer(Buffer::Utf8(text))
    }
}
impl From<&str> for StreamData {
    fn from(value: &str) -> Self {
        value.to_owned().into()
    }
}
impl From<&[u8]> for StreamData {
    fn from(value: &[u8]) -> Self {
        value.to_vec().into()
    }
}
impl From<&StreamData> for String {
    fn from(value: &StreamData) -> Self {
        value.text_view().to_owned()
    }
}
impl PartialEq<str> for StreamData {
    fn eq(&self, other: &str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
impl PartialEq<&str> for StreamData {
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
impl PartialEq<String> for StreamData {
    fn eq(&self, other: &String) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
impl PartialEq<StreamData> for String {
    fn eq(&self, other: &StreamData) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
impl PartialEq<StreamData> for str {
    fn eq(&self, other: &StreamData) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl std::ops::Deref for StreamData {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        self.text_view()
    }
}

impl std::ops::Add<&StreamData> for StreamData {
    type Output = StreamData;
    fn add(mut self, rhs: &StreamData) -> Self::Output {
        self.append(rhs);
        self
    }
}

impl serde::Serialize for StreamData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.text_view())
    }
}

#[cfg(test)]
mod tests {
    use super::StreamData;
    use proptest::prelude::*;

    #[test]
    fn bounded_append_preserves_prefix_and_releases_storage() {
        let budget = crate::limits::ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_live_intermediate_bytes(32),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let mut stream = StreamData::new();
        assert!(
            !stream
                .try_append(&StreamData::from(&[0xc3][..]), 2, &budget)
                .unwrap()
        );
        assert!(
            stream
                .try_append(&StreamData::from(&[0xa9, b'x'][..]), 2, &budget)
                .unwrap()
        );
        assert_eq!(stream.text_lossy(), "é");
        // The completed scalar is valid UTF-8 again: one copy.
        assert!(budget.live_bytes_for_test() >= 2);
        drop(stream);
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn bounded_append_charges_cached_text_before_growth() {
        let budget = crate::limits::ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_live_intermediate_bytes(3),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let mut stream = StreamData::new();
        assert!(
            stream
                .try_append(&StreamData::from(&[0xff][..]), 1, &budget)
                .is_err()
        );
        assert!(stream.is_empty());
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    proptest! {
        #[test]
        fn bounded_append_decodes_the_retained_bytes(
            left in proptest::collection::vec(any::<u8>(), 0..32),
            right in proptest::collection::vec(any::<u8>(), 0..32),
            room in 0..40usize,
        ) {
            let budget = crate::limits::ExecutionBudget::new(
                &crate::ExecutionLimits::new(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
            let limit = left.len() + room;
            let mut stream = StreamData::from(left.clone());
            let truncated = stream.try_append(&StreamData::from(right.clone()), limit, &budget).unwrap();
            let prefix: Vec<u8> = left.into_iter().chain(right.iter().copied()).take(limit).collect();
            prop_assert_eq!(truncated, right.len() > room);
            prop_assert_eq!(stream.as_bytes(), prefix.as_slice());
            prop_assert_eq!(stream.text_lossy(), String::from_utf8_lossy(&prefix));
        }

        #[test]
        fn appending_chunks_preserves_the_combined_lossy_view(
            left in proptest::collection::vec(any::<u8>(), 0..64),
            right in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let mut stream = StreamData::from(left.clone());
            stream.append(&StreamData::from(right.clone()));
            let joined: Vec<u8> = left.into_iter().chain(right).collect();
            prop_assert_eq!(stream.as_bytes(), joined.as_slice());
            prop_assert_eq!(stream.text_lossy(), String::from_utf8_lossy(&joined));
        }

        #[test]
        fn appending_text_and_individual_bytes_preserves_decoding(
            left in proptest::collection::vec(any::<u8>(), 0..64),
            right in any::<String>(),
            byte in any::<u8>(),
        ) {
            let mut stream = StreamData::from(left.clone());
            stream.append_text(&right);
            stream.push_byte(byte);
            let mut joined = left;
            joined.extend_from_slice(right.as_bytes());
            joined.push(byte);
            prop_assert_eq!(stream.as_bytes(), joined.as_slice());
            prop_assert_eq!(stream.text_lossy(), String::from_utf8_lossy(&joined));
        }
    }

    proptest! {
        #[test]
        fn consuming_a_prefix_keeps_the_rest_and_its_lossy_view(
            bytes in proptest::collection::vec(any::<u8>(), 0..96),
            cuts in proptest::collection::vec(0..24usize, 0..8),
        ) {
            let mut stream = StreamData::from(bytes.clone());
            let shared = stream.clone();
            let mut at = 0;
            for cut in cuts {
                stream.consume_front(cut);
                at = (at + cut).min(bytes.len());
                prop_assert_eq!(stream.as_bytes(), &bytes[at..]);
                prop_assert_eq!(stream.text_lossy(), String::from_utf8_lossy(&bytes[at..]));
            }
            // Clones share the buffer and keep their own position.
            prop_assert_eq!(shared.as_bytes(), bytes.as_slice());
            let mut grown = stream.clone();
            grown.append(&StreamData::from(&b"tail"[..]));
            prop_assert_eq!(&grown.as_bytes()[..stream.len()], stream.as_bytes());
        }
    }

    #[test]
    fn spare_capacity_is_released_before_it_is_charged() {
        let budget = crate::limits::ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_live_intermediate_bytes(200_000),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        for lossy in [false, true] {
            let mut bytes = Vec::with_capacity(190_000);
            bytes.resize(50_000, if lossy { 0xff } else { b'x' });
            let before = budget.live_bytes_for_test();
            let mut data = StreamData::from(bytes);
            data.admit_storage(&budget).unwrap();
            let charged = budget.live_bytes_for_test() - before;
            // The decoded copy of invalid bytes takes three times their size.
            let expected = if lossy { 200_000 } else { 50_000 };
            assert_eq!(charged, expected);
            assert_eq!(data.len(), 50_000);
        }
    }

    #[test]
    fn clone_and_consume_do_not_copy_the_buffer() {
        let stream = StreamData::from("a\nb\nc\n".repeat(1000));
        let mut cursor = stream.clone();
        assert!(cursor.is_view_of(&stream));
        cursor.consume_front(2);
        assert!(!cursor.is_view_of(&stream));
        let view = cursor.clone();
        assert!(view.is_view_of(&cursor));
        assert_eq!(&view.as_bytes()[..4], b"b\nc\n");
        // Same bytes in a different buffer are not a view.
        assert!(!StreamData::from(view.as_bytes()).is_view_of(&view));
        assert!(!StreamData::new().is_view_of(&StreamData::new()));
    }

    #[test]
    fn admitted_bytes_preserve_lossy_text_and_lease() {
        let budget = crate::limits::ExecutionBudget::new(
            &crate::ExecutionLimits::new(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let bytes = b"a\xff\0".to_vec();
        let raw = budget.lease_bytes(bytes.capacity()).unwrap();
        let (stream, text) = StreamData::from_admitted_bytes(bytes, &budget).unwrap();
        assert_eq!(stream.as_bytes(), b"a\xff\0");
        assert_eq!(stream.text_lossy(), "a\u{fffd}\0");
        assert!(budget.live_bytes_for_test() >= 8);
        drop((stream, raw, text));
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn budgeted_string_stream_is_one_copy() {
        // The string's storage becomes the bytes: no second representation,
        // so four bytes of text fit a four-byte budget exactly.
        let budget = crate::limits::ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_live_intermediate_bytes(4),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let mut text = crate::limits::BudgetedString::new(Some(&budget)).unwrap();
        text.try_push_str("text").unwrap();
        let (stream, storage) = StreamData::from_budgeted_string(text, Some(&budget)).unwrap();
        assert_eq!(stream.as_bytes(), b"text");
        assert_eq!(stream.text_lossy(), "text");
        assert_eq!(budget.live_bytes_for_test(), 4);
        drop((stream, storage));
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn budgeted_text_preserves_bytes_and_lossy_decoding() {
        for input in [
            b"plain".as_slice(),
            "é".as_bytes(),
            b"a\xff\xc3z\0",
            b"\xf0\x90\x80",
        ] {
            let budget = crate::limits::ExecutionBudget::new(
                &crate::limits::ExecutionLimits::default(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
            let mut bytes = crate::limits::BudgetedBytes::new(Some(&budget)).unwrap();
            bytes.try_extend_from_slice(input).unwrap();
            let (stream, _storage) = StreamData::from_budgeted_bytes(bytes, &budget).unwrap();
            assert_eq!(stream.as_bytes(), input);
            assert_eq!(stream.text_lossy(), String::from_utf8_lossy(input));
        }
    }

    #[test]
    fn budgeted_text_copy_counts_against_live_memory() {
        // Invalid UTF-8 keeps a decoded copy: 4 raw + 6 bytes of text.
        let limits = crate::limits::ExecutionLimits::new().max_live_intermediate_bytes(9);
        let budget = crate::limits::ExecutionBudget::new(
            &limits,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let mut bytes = crate::limits::BudgetedBytes::new(Some(&budget)).unwrap();
        bytes.try_extend_from_slice(b"t\xffxt").unwrap();
        let error = StreamData::from_budgeted_bytes(bytes, &budget).unwrap_err();
        assert!(error.to_string().contains("live intermediate"), "{error}");
    }

    #[test]
    fn append_redecodes_utf8_split_across_chunks() {
        let mut stream = StreamData::from(vec![0xc3]);
        stream.append(&StreamData::from(vec![0xa9]));

        assert_eq!(stream.as_bytes(), "é".as_bytes());
        assert_eq!(stream.text_lossy(), "é");
    }

    #[test]
    fn append_handles_all_splits_of_valid_and_invalid_utf8() {
        for bytes in [
            "aé€🦀z".as_bytes(),
            b"\xf0\x90\x80",
            b"\xe2\x82x\xff\xc3\xa9",
            b"\xed\xa0\x80\0\xf4\x90\x80\x80",
        ] {
            for split in 0..=bytes.len() {
                let mut stream = StreamData::from(&bytes[..split]);
                stream.append(&StreamData::from(&bytes[split..]));
                assert_eq!(stream.text_lossy(), String::from_utf8_lossy(bytes));
            }
            let mut stream = StreamData::new();
            for byte in bytes {
                stream.push_byte(*byte);
            }
            assert_eq!(stream.as_bytes(), bytes);
            assert_eq!(stream.text_lossy(), String::from_utf8_lossy(bytes));
        }
    }
}
