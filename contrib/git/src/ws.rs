//! Whitespace errors: which there are, how they are found and mended.

use crate::error::Res;
use crate::ignore::Attr;
use crate::repo::Repo;

pub(crate) const AT_EOL: u32 = 1;
pub(crate) const BEFORE_TAB: u32 = 2;
pub(crate) const INDENT_SPACES: u32 = 4;
pub(crate) const CR_AT_EOL: u32 = 8;
pub(crate) const AT_EOF: u32 = 16;
pub(crate) const TAB_IN_INDENT: u32 = 32;
pub(crate) const INCOMPLETE: u32 = 64;

const NAMES: [(&str, u32); 8] = [
    ("trailing-space", AT_EOL | AT_EOF),
    ("space-before-tab", BEFORE_TAB),
    ("indent-with-non-tab", INDENT_SPACES),
    ("cr-at-eol", CR_AT_EOL),
    ("blank-at-eol", AT_EOL),
    ("blank-at-eof", AT_EOF),
    ("tab-in-indent", TAB_IN_INDENT),
    ("incomplete-line", INCOMPLETE),
];

/// What counts as an error in one file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rule {
    pub(crate) bits: u32,
    pub(crate) tab: usize,
}

impl Default for Rule {
    fn default() -> Self {
        Rule {
            bits: AT_EOL | AT_EOF | BEFORE_TAB,
            tab: 8,
        }
    }
}

fn space(b: &u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

pub(crate) fn is_blank(line: &[u8]) -> bool {
    line.iter().all(space)
}

impl Rule {
    pub(crate) const NONE: Rule = Rule { bits: 0, tab: 8 };

    pub(crate) fn parse(text: &str) -> Self {
        let mut rule = Rule::default();
        for word in text.split(',').map(str::trim) {
            let (off, word) = match word.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, word),
            };
            if word.is_empty() {
                continue;
            }
            for (name, bits) in NAMES {
                if name.starts_with(word) {
                    if off {
                        rule.bits &= !bits;
                    } else {
                        rule.bits |= bits;
                    }
                    break;
                }
            }
            if let Some(n) = word
                .strip_prefix("tabwidth=")
                .and_then(|n| n.parse().ok())
                .filter(|n| (1..64).contains(n))
            {
                rule.tab = n;
            }
        }
        rule
    }

    /// The errors in an added line, with its line end.
    pub(crate) fn check(self, line: &[u8]) -> u32 {
        let mut found = 0;
        let text = match line.strip_suffix(b"\n") {
            Some(text) => text,
            None => {
                found |= self.bits & INCOMPLETE;
                line
            }
        };
        let text = match text.strip_suffix(b"\r") {
            Some(text) if self.bits & CR_AT_EOL != 0 => text,
            _ => text,
        };
        let mut end = text.len();
        if self.bits & AT_EOL != 0 {
            end = text.iter().rposition(|b| !space(b)).map_or(0, |n| n + 1);
            if end < text.len() {
                found |= AT_EOL;
            }
        }
        // `from` is behind the last tab of the indent.
        let (mut at, mut from) = (0, 0);
        while at < end {
            match text[at] {
                b' ' => {}
                b'\t' => {
                    if self.bits & BEFORE_TAB != 0 && from < at {
                        found |= BEFORE_TAB;
                    } else {
                        found |= self.bits & TAB_IN_INDENT;
                    }
                    from = at + 1;
                }
                _ => break,
            }
            at += 1;
        }
        if self.bits & INDENT_SPACES != 0 && at - from >= self.tab {
            found |= INDENT_SPACES;
        }
        found
    }

    /// Write a line without its end in color, with its errors marked.
    pub(crate) fn paint(self, text: &[u8], set: &[u8], out: &mut Vec<u8>) {
        const MARK: &[u8] = b"\x1b[41m";
        const RESET: &[u8] = b"\x1b[m";
        let mut put = |color: Option<&[u8]>, part: &[u8]| {
            if let Some(color) = color.filter(|_| !part.is_empty()) {
                out.extend_from_slice(color);
                out.extend_from_slice(part);
                out.extend_from_slice(RESET);
            } else {
                out.extend_from_slice(part);
            }
        };
        let (line, cr) = match text.strip_suffix(b"\r") {
            Some(line) if self.bits & CR_AT_EOL != 0 => (line, true),
            _ => (text, false),
        };
        let end = match self.bits & AT_EOL {
            0 => line.len(),
            _ => line.iter().rposition(|b| !space(b)).map_or(0, |n| n + 1),
        };
        let mut done = 0;
        // The tabs of the indent have no color.
        for at in 0..end {
            match line[at] {
                b' ' => {}
                b'\t' => {
                    if self.bits & BEFORE_TAB != 0 && done < at {
                        put(Some(MARK), &line[done..at]);
                        put(None, &line[at..at + 1]);
                    } else if self.bits & TAB_IN_INDENT != 0 {
                        put(None, &line[done..at]);
                        put(Some(MARK), &line[at..at + 1]);
                    } else {
                        put(None, &line[done..at + 1]);
                    }
                    done = at + 1;
                }
                _ => {
                    if self.bits & INDENT_SPACES != 0 && at - done >= self.tab {
                        put(Some(MARK), &line[done..at]);
                        done = at;
                    }
                    break;
                }
            }
        }
        put(Some(set), &line[done..end]);
        put(Some(MARK), &line[end..]);
        if cr {
            out.push(b'\r');
        }
    }

    /// The line without its errors, and whether that changed it.
    pub(crate) fn fix(self, line: &[u8]) -> (Vec<u8>, bool) {
        let mut text = line;
        let mut fixed = false;
        let (mut newline, mut cr) = (false, false);
        if self.bits & INCOMPLETE != 0 && !line.is_empty() && !line.ends_with(b"\n") {
            fixed = true;
            newline = true;
        }
        if self.bits & AT_EOL != 0 {
            if let Some(rest) = text.strip_suffix(b"\n") {
                newline = true;
                text = rest;
                if let Some(rest) = text.strip_suffix(b"\r") {
                    cr = self.bits & CR_AT_EOL != 0;
                    text = rest;
                }
            }
            let end = text.iter().rposition(|b| !space(b)).map_or(0, |n| n + 1);
            fixed |= end < text.len();
            text = &text[..end];
        }
        let (mut last_tab, mut last_space) = (None, None);
        let mut mend = false;
        for (n, b) in text.iter().enumerate() {
            match b {
                b'\t' => {
                    last_tab = Some(n);
                    mend |= self.bits & BEFORE_TAB != 0 && last_space.is_some();
                }
                b' ' => {
                    last_space = Some(n);
                    mend |= self.bits & INDENT_SPACES != 0
                        && n + 1 - last_tab.map_or(0, |t: usize| t + 1) >= self.tab;
                }
                _ => break,
            }
        }
        let mut out = Vec::with_capacity(line.len() + 2);
        let after = |at: Option<usize>| at.map_or(0, |n| n + 1);
        if mend {
            let mut indent = after(last_tab);
            if self.bits & INDENT_SPACES != 0 {
                indent = indent.max(after(last_space));
            }
            let mut spaces = 0;
            for b in &text[..indent] {
                if *b == b' ' {
                    spaces += 1;
                    if spaces == self.tab {
                        out.push(b'\t');
                        spaces = 0;
                    }
                } else {
                    spaces = 0;
                    out.push(*b);
                }
            }
            out.extend(std::iter::repeat_n(b' ', spaces));
            text = &text[indent..];
            fixed = true;
        } else if self.bits & TAB_IN_INDENT != 0 && last_tab.is_some() {
            let indent = after(last_tab);
            for b in &text[..indent] {
                out.push(b' ');
                while *b == b'\t' && out.len() % self.tab != 0 {
                    out.push(b' ');
                }
            }
            text = &text[indent..];
            fixed = true;
        }
        out.extend_from_slice(text);
        if cr {
            out.push(b'\r');
        }
        if newline {
            out.push(b'\n');
        }
        (out, fixed)
    }
}

/// How errors are called.
pub(crate) fn describe(found: u32) -> String {
    let mut out = Vec::new();
    if found & AT_EOL != 0 {
        out.push("trailing whitespace");
    } else if found & AT_EOF != 0 {
        out.push("new blank line at EOF");
    }
    for (bit, text) in [
        (BEFORE_TAB, "space before tab in indent"),
        (INDENT_SPACES, "indent with spaces"),
        (TAB_IN_INDENT, "tab in indent"),
        (INCOMPLETE, "no newline at the end of file"),
    ] {
        if found & bit != 0 {
            out.push(text);
        }
    }
    out.join(", ")
}

impl Repo {
    /// `core.whitespace` and the `whitespace` attribute of a path.
    pub(crate) async fn whitespace_rule(&self, path: &str) -> Res<Rule> {
        let general = self
            .config
            .get("core.whitespace")
            .map(Rule::parse)
            .unwrap_or_default();
        Ok(match self.attrs_of(path).await?.get("whitespace") {
            Some(Attr::Set) => Rule {
                bits: AT_EOL | AT_EOF | BEFORE_TAB | INDENT_SPACES | INCOMPLETE,
                tab: general.tab,
            },
            Some(Attr::Unset) => Rule {
                bits: 0,
                tab: general.tab,
            },
            Some(Attr::Value(text)) => Rule::parse(text),
            _ => general,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_errors() {
        let rule = Rule::default();
        assert_eq!(rule.check(b"fine\n"), 0);
        assert_eq!(rule.check(b"end \n"), AT_EOL);
        assert_eq!(rule.check(b"dos\r\n"), AT_EOL);
        assert_eq!(rule.check(b" \tx\n"), BEFORE_TAB);
        assert_eq!(rule.check(b"        x\n"), 0);
        assert_eq!(rule.check(b"no newline"), 0);
        let rule = Rule::parse(
            "cr-at-eol,indent-with-non-tab,-space-before-tab,tabwidth=4,incomplete-line",
        );
        assert_eq!(rule.check(b"dos\r\n"), 0);
        assert_eq!(rule.check(b"    x\n"), INDENT_SPACES);
        assert_eq!(rule.check(b"   x\n"), 0);
        assert_eq!(rule.check(b" \tx"), INCOMPLETE);
        assert_eq!(
            Rule::parse("tab-in-indent").check(b"\tx \n"),
            TAB_IN_INDENT | AT_EOL
        );
        assert_eq!(
            describe(AT_EOL | BEFORE_TAB),
            "trailing whitespace, space before tab in indent"
        );
    }

    #[test]
    fn mends_errors() {
        let rule = Rule::default();
        assert_eq!(rule.fix(b"a  \n"), (b"a\n".to_vec(), true));
        assert_eq!(rule.fix(b"a\n"), (b"a\n".to_vec(), false));
        assert_eq!(rule.fix(b"  \tx\n"), (b"\tx\n".to_vec(), true));
        let rule = Rule::parse("indent-with-non-tab,tabwidth=4");
        assert_eq!(rule.fix(b"      x\n"), (b"\t  x\n".to_vec(), true));
        assert_eq!(
            Rule::parse("tab-in-indent,-space-before-tab").fix(b"  \tx"),
            (b"        x".to_vec(), true)
        );
        assert_eq!(
            Rule::parse("incomplete-line").fix(b"x"),
            (b"x\n".to_vec(), true)
        );
        for text in [&b" \t  \t x \n"[..], b"\t\t  ", b"          y\r\n"] {
            for name in [
                "indent-with-non-tab",
                "tab-in-indent,-space-before-tab",
                "cr-at-eol",
            ] {
                let rule = Rule::parse(name);
                assert_eq!(
                    rule.check(&rule.fix(text).0) & !INCOMPLETE,
                    0,
                    "{name} {text:?}"
                );
            }
        }
    }
}
