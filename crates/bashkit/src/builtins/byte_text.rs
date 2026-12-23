//! Text helpers on raw bytes, for line tools that must not change their input.
//!
//! Decision (#3191): a tool that only compares, selects or moves lines works
//! on bytes, so Latin-1 or binary input comes out as it went in. Decoding
//! first turned every invalid byte into the same U+FFFD, which also made
//! different lines equal (`sort -u`, `uniq`, `comm`). Where a tool counts
//! characters, a valid UTF-8 character or one invalid byte is one unit.

/// Split into records: only the final terminator is dropped, empty records
/// are kept, and empty input has no records.
pub(super) fn records(text: &[u8], sep: u8) -> impl Iterator<Item = &[u8]> {
    let body = text.strip_suffix(&[sep]).unwrap_or(text);
    (!text.is_empty())
        .then(|| body.split(move |&b| b == sep))
        .into_iter()
        .flatten()
}

/// Length of the unit that `s` starts with; 0 only for empty input.
pub(super) fn unit_len(s: &[u8]) -> usize {
    match s.first() {
        None => 0,
        Some(b) if b.is_ascii() => 1,
        Some(_) => s[..s.len().min(4)]
            .utf8_chunks()
            .next()
            .and_then(|chunk| chunk.valid().chars().next())
            .map_or(1, char::len_utf8),
    }
}

/// The units of `s`: UTF-8 characters and single invalid bytes.
pub(super) fn units(mut s: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let (unit, rest) = s.split_at(unit_len(s));
        s = rest;
        (!unit.is_empty()).then_some(unit)
    })
}

/// Position `n` units after `pos`, or the end.
pub(super) fn advance_units(s: &[u8], mut pos: usize, n: usize) -> usize {
    for _ in 0..n {
        if pos >= s.len() {
            break;
        }
        pos += unit_len(&s[pos..]);
    }
    pos
}

/// First position of a non-empty `needle` in `s`.
pub(super) fn find(s: &[u8], needle: &[u8]) -> Option<usize> {
    match needle {
        [b] => s.iter().position(|c| c == b),
        _ => s.windows(needle.len()).position(|w| w == needle),
    }
}

/// Unicode lowercase of the valid text; invalid bytes stay as they are, so
/// they never compare equal to each other.
pub(super) fn to_lowercase(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for chunk in s.utf8_chunks() {
        out.extend_from_slice(chunk.valid().to_lowercase().as_bytes());
        out.extend_from_slice(chunk.invalid());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_keep_empty_and_unterminated_lines() {
        let split = |s: &'static [u8]| records(s, b'\n').collect::<Vec<_>>();
        assert!(split(b"").is_empty());
        assert_eq!(split(b"\n"), [b""]);
        assert_eq!(split(b"a\n\n\xff"), [&b"a"[..], b"", b"\xff"]);
    }

    #[test]
    fn units_split_invalid_bytes_one_by_one() {
        // Valid 2-byte char, lone continuation, truncated 3-byte char.
        let s = b"a\xc3\xb6\x80\xe2\x82";
        assert_eq!(
            units(s).collect::<Vec<_>>(),
            [&b"a"[..], b"\xc3\xb6", b"\x80", b"\xe2", b"\x82"]
        );
        assert_eq!(advance_units(s, 0, 2), 3);
        assert_eq!(advance_units(s, 0, 99), s.len());
    }

    #[test]
    fn find_and_lowercase() {
        assert_eq!(find(b"a\xc3\xb6b", "ö".as_bytes()), Some(1));
        assert_eq!(find(b"a", b"long"), None);
        assert_eq!(to_lowercase(b"\xc3\x96A\xff\xfeB"), b"\xc3\xb6a\xff\xfeb");
    }
}
