//! Object names (SHA-1).

use std::fmt;

/// The name of an object.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) struct Oid(pub(crate) [u8; 20]);

impl Oid {
    pub(crate) const ZERO: Oid = Oid([0; 20]);
    /// The tree with no entries. Known without being stored.
    pub(crate) const EMPTY_TREE: Oid = Oid([
        0x4b, 0x82, 0x5d, 0xc6, 0x42, 0xcb, 0x6e, 0xb9, 0xa0, 0x60, 0xe5, 0x4b, 0xf8, 0xd6, 0x92,
        0x88, 0xfb, 0xee, 0x49, 0x04,
    ]);
    pub(crate) const EMPTY_BLOB: Oid = Oid([
        0xe6, 0x9d, 0xe2, 0x9b, 0xb2, 0xd1, 0xd6, 0x43, 0x4b, 0x8b, 0x29, 0xae, 0x77, 0x5a, 0xd8,
        0xc2, 0xe4, 0x8c, 0x53, 0x91,
    ]);

    pub(crate) fn is_zero(&self) -> bool {
        *self == Self::ZERO
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self(bytes.get(..20)?.try_into().ok()?))
    }

    /// All 40 digits, either case.
    pub(crate) fn parse(hex: &str) -> Option<Self> {
        Self::parse_bytes(hex.as_bytes())
    }

    pub(crate) fn parse_bytes(hex: &[u8]) -> Option<Self> {
        if hex.len() != 40 {
            return None;
        }
        let mut out = [0; 20];
        for (byte, pair) in out.iter_mut().zip(hex.as_chunks::<2>().0) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(Self(out))
    }

    pub(crate) fn hex(&self) -> String {
        self.to_string()
    }

    /// The `n`-th hex digit.
    pub(crate) fn nibble(&self, n: usize) -> u8 {
        let byte = self.0[n / 2];
        if n.is_multiple_of(2) {
            byte >> 4
        } else {
            byte & 15
        }
    }

    /// How many leading hex digits two names share.
    pub(crate) fn common_digits(&self, other: &Oid) -> usize {
        (0..40)
            .take_while(|&n| self.nibble(n) == other.nibble(n))
            .count()
    }

    pub(crate) fn starts_with(&self, prefix: &str) -> bool {
        prefix.len() <= 40
            && prefix
                .bytes()
                .enumerate()
                .all(|(n, c)| digit(c) == Some(self.nibble(n)))
    }
}

fn digit(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut hex = [0u8; 40];
        for (n, slot) in hex.iter_mut().enumerate() {
            *slot = DIGITS[self.nibble(n) as usize];
        }
        f.pad(std::str::from_utf8(&hex).unwrap_or_default())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// SHA-1 that notices the known collision attacks, as git's own does.
/// THREAT[TM-GIT-021]: without it two objects could share a name.
#[derive(Default)]
pub(crate) struct Hasher(sha1_checked::Sha1);

impl Hasher {
    pub(crate) fn update(&mut self, data: &[u8]) {
        use sha1_checked::Digest;
        self.0.update(data);
    }

    /// `None`: the input carries a collision attack.
    pub(crate) fn finish(self) -> Option<Oid> {
        let result = self.0.try_finalize();
        if result.has_collision() {
            return None;
        }
        Oid::from_bytes(result.hash())
    }
}

/// The name of an object with this content.
pub(crate) fn object_id(kind: &str, data: &[u8]) -> Option<Oid> {
    let mut hasher = Hasher::default();
    hasher.update(format!("{kind} {}\0", data.len()).as_bytes());
    hasher.update(data);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(object_id("tree", b""), Some(Oid::EMPTY_TREE));
        assert_eq!(object_id("blob", b""), Some(Oid::EMPTY_BLOB));
        let oid = Oid::parse("95d09f2b10159347eece71399a7e2e907ea3df4f").unwrap();
        assert_eq!(oid.hex(), "95d09f2b10159347eece71399a7e2e907ea3df4f");
        assert_eq!(object_id("blob", b"hello world"), Some(oid));
        assert!(oid.starts_with("95D09"));
        assert!(!oid.starts_with("95d08"));
        assert!(Oid::parse("95d0").is_none());
        assert!(Oid::parse(&"g".repeat(40)).is_none());
    }
}
