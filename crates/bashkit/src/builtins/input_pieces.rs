//! Input that a filter gives back as it reads it.
//!
//! Important decision (#3257): a filter whose output is as long as its input
//! needs room for one of the two, not for both. The input a command has to
//! itself (`sed s/a/b/ < big`, a pipeline stage) is handed over to it
//! (`Context::take_stdin`), cut into pieces, and each piece is freed, with its
//! part of the live-bytes lease, once it is read. Input that others can still
//! see (`tr a b < <(cmd)` while `cmd`'s buffer is open) is read in place.

use std::collections::VecDeque;

use crate::StreamData;
use crate::limits::ExecutionBudgetLease;

/// Smallest piece. Cutting a buffer moves its tail at most [`MAX_PIECES`]
/// times, so the cost stays linear.
const PIECE_BYTES: usize = 64 * 1024;
const MAX_PIECES: usize = 16;

#[derive(Default)]
pub(crate) struct InputPieces {
    pieces: VecDeque<Vec<u8>>,
    /// For what is in `pieces`.
    lease: Option<ExecutionBudgetLease>,
    shared: StreamData,
    shared_pos: usize,
}

impl From<StreamData> for InputPieces {
    fn from(data: StreamData) -> Self {
        match data.into_sole_bytes() {
            Ok((bytes, lease)) => Self {
                pieces: cut(bytes),
                lease,
                ..Self::default()
            },
            Err(shared) => Self {
                shared,
                ..Self::default()
            },
        }
    }
}

impl From<Vec<u8>> for InputPieces {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            pieces: cut(bytes),
            ..Self::default()
        }
    }
}

fn cut(mut bytes: Vec<u8>) -> VecDeque<Vec<u8>> {
    let size = PIECE_BYTES.max(bytes.len().div_ceil(MAX_PIECES));
    let mut pieces = VecDeque::new();
    while bytes.len() > size {
        let at = (bytes.len() - 1) / size * size;
        pieces.push_front(bytes.split_off(at));
        bytes.shrink_to_fit();
    }
    if !bytes.is_empty() {
        pieces.push_front(bytes);
    }
    pieces
}

impl InputPieces {
    /// Bytes not read yet.
    pub(crate) fn len(&self) -> usize {
        self.pieces.iter().map(Vec::len).sum::<usize>() + self.shared.len() - self.shared_pos
    }

    /// Length of the piece that `next` gives.
    pub(crate) fn next_len(&self) -> usize {
        self.pieces.front().map_or_else(
            || (self.shared.len() - self.shared_pos).min(PIECE_BYTES),
            Vec::len,
        )
    }
}

impl Iterator for InputPieces {
    type Item = Vec<u8>;

    /// The next piece, no longer charged: the caller holds one at a time.
    fn next(&mut self) -> Option<Vec<u8>> {
        if let Some(piece) = self.pieces.pop_front() {
            let left = self.pieces.iter().map(Vec::capacity).sum();
            if let Some(lease) = &mut self.lease {
                lease.release_down_to(left);
            }
            return Some(piece);
        }
        let rest = &self.shared.as_bytes()[self.shared_pos..];
        if rest.is_empty() {
            return None;
        }
        let piece = rest[..rest.len().min(PIECE_BYTES)].to_vec();
        self.shared_pos += piece.len();
        Some(piece)
    }
}

/// The pieces as one buffered reader.
#[derive(Default)]
pub(crate) struct PieceReader {
    pieces: InputPieces,
    piece: Vec<u8>,
    pos: usize,
}

impl From<InputPieces> for PieceReader {
    fn from(pieces: InputPieces) -> Self {
        Self {
            pieces,
            ..Self::default()
        }
    }
}

impl std::io::Read for PieceReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = std::io::BufRead::fill_buf(self)?.read(out)?;
        self.pos += n;
        Ok(n)
    }
}

impl std::io::BufRead for PieceReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.pos >= self.piece.len() {
            // Free the old piece first.
            self.piece = Vec::new();
            self.piece = self.pieces.next().unwrap_or_default();
            self.pos = 0;
        }
        Ok(&self.piece[self.pos..])
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
    }
}

/// The text of several inputs one after the other. Each is decoded on its
/// own, with U+FFFD for invalid bytes, as if it were decoded at once.
pub(crate) struct TextPieces {
    inputs: VecDeque<StreamData>,
    current: InputPieces,
    /// The first bytes of a character that the next piece completes.
    carry: Vec<u8>,
}

impl TextPieces {
    pub(crate) fn new(inputs: Vec<StreamData>) -> Self {
        Self {
            inputs: inputs.into(),
            current: InputPieces::default(),
            carry: Vec::new(),
        }
    }
}

fn into_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Length of `data` without a character that is cut off at its end.
fn whole_chars(data: &[u8]) -> usize {
    for back in 1..=data.len().min(3) {
        let at = data.len() - back;
        let needs = match data[at] {
            0x80..=0xBF => continue,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        return if needs > back { at } else { data.len() };
    }
    data.len()
}

impl Iterator for TextPieces {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        loop {
            if let Some(piece) = self.current.next() {
                let mut bytes = std::mem::take(&mut self.carry);
                if bytes.is_empty() {
                    bytes = piece;
                } else {
                    bytes.extend_from_slice(&piece);
                }
                self.carry = bytes.split_off(whole_chars(&bytes));
                if !bytes.is_empty() {
                    return Some(into_text(bytes));
                }
            } else if !self.carry.is_empty() {
                return Some(into_text(std::mem::take(&mut self.carry)));
            } else {
                self.current = self.inputs.pop_front()?.into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{ExecutionBudget, ExecutionLimits};
    use std::sync::{Arc, atomic::AtomicBool};

    fn budget(bytes: u64) -> ExecutionBudget {
        ExecutionBudget::new(
            &ExecutionLimits::new().max_live_intermediate_bytes(bytes),
            Arc::new(AtomicBool::new(false)),
        )
    }

    #[test]
    fn pieces_join_to_the_input() {
        for len in [0, 1, PIECE_BYTES - 1, PIECE_BYTES, PIECE_BYTES + 1, 5 << 20] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let sole = InputPieces::from(StreamData::from(data.clone()));
            assert_eq!(sole.len(), len);
            assert!(sole.pieces.len() <= MAX_PIECES);
            assert!(sole.flatten().eq(data.iter().copied()), "{len}");

            let stream = StreamData::from(data.clone());
            let shared = InputPieces::from(stream.clone());
            assert!(shared.pieces.is_empty());
            assert!(shared.flatten().eq(data.iter().copied()), "{len}");
        }
    }

    #[test]
    fn a_consumed_front_is_not_read_again() {
        let mut stream = StreamData::from("one\ntwo\n");
        stream.consume_front(4);
        assert!(InputPieces::from(stream).flatten().eq(*b"two\n"));
    }

    #[test]
    fn lease_shrinks_as_pieces_are_read() {
        let budget = budget(10 << 20);
        let mut stream = StreamData::from(vec![b'x'; 1 << 20]);
        stream.admit_storage(&budget).unwrap();
        let mut held = budget.live_bytes_for_test();
        assert_eq!(held, 1 << 20);
        let mut pieces = InputPieces::from(stream);
        while pieces.next().is_some() {
            let now = budget.live_bytes_for_test();
            assert!(now < held, "{now} after {held}");
            held = now;
        }
        assert_eq!(held, 0);
    }

    #[test]
    fn text_is_decoded_as_one() {
        // Characters of every length, and invalid bytes, across each border.
        for shift in 0..4 {
            for unit in ["é", "€", "😀"] {
                let mut data = vec![b'a'; shift];
                data.extend(unit.repeat(PIECE_BYTES).as_bytes());
                data.extend(b"\xff\xe2\x82");
                let expected = String::from_utf8_lossy(&data).into_owned();
                let text: String = TextPieces::new(vec![data.clone().into()]).collect();
                assert!(text == expected, "{shift} {unit}");
                // A cut character does not run on into the next input.
                let text: String =
                    TextPieces::new(vec![data.into(), b"\xacz".to_vec().into()]).collect();
                assert!(text == expected.clone() + "\u{fffd}z", "{shift} {unit}");
            }
        }
    }
}
