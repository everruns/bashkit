//! POSIX character classes (`[[:alpha:]]`) of shell patterns, `[[ =~ ]]` and
//! `find -name`.
//!
//! Decision: the members outside of ASCII follow glibc's `C.UTF-8`, as far as
//! `char` and `regex` know them. Not the same: digits such as `٣`, which are
//! letters in glibc, are punctuation here.

/// Whether `c` is in the class `name`. `None` for a name that POSIX does not
/// define.
pub(crate) fn contains(name: &str, c: char) -> Option<bool> {
    // Without the no-break ones, as in glibc.
    let blank = matches!(c, ' ' | '\t' | '\u{1680}' | '\u{2000}'..='\u{2006}'
        | '\u{2008}'..='\u{200a}' | '\u{205f}' | '\u{3000}');
    let space = blank || matches!(c, '\n'..='\r' | '\u{2028}' | '\u{2029}');
    let graph = !c.is_control() && !space;
    let alnum = c.is_alphabetic() || c.is_ascii_digit();
    Some(match name {
        "alnum" => alnum,
        "alpha" => c.is_alphabetic(),
        "blank" => blank,
        "cntrl" => c.is_control(),
        "digit" => c.is_ascii_digit(),
        "graph" => graph,
        "lower" => c.is_lowercase(),
        "print" => !c.is_control(),
        "punct" => graph && !alnum,
        "space" => space,
        "upper" => c.is_uppercase(),
        "xdigit" => c.is_ascii_hexdigit(),
        _ => return None,
    })
}

/// The members of the class `name` outside of ASCII, for the inside of a
/// `regex` bracket.
fn wide_syntax(name: &str) -> String {
    let blank = r"\u{1680}\u{2000}-\u{2006}\u{2008}-\u{200a}\u{205f}\u{3000}";
    let space = format!(r"{blank}\u{{2028}}\u{{2029}}");
    match name {
        "alnum" | "alpha" => r"\p{Alphabetic}".into(),
        "blank" => blank.into(),
        "cntrl" => r"\u{80}-\u{9f}".into(),
        "graph" => format!(r"[^\x00-\u{{9f}}{space}]"),
        "lower" => r"\p{Lowercase}".into(),
        "print" => r"[^\x00-\u{9f}]".into(),
        "punct" => format!(r"[^\x00-\u{{9f}}{space}\p{{Alphabetic}}]"),
        "space" => space,
        "upper" => r"\p{Uppercase}".into(),
        _ => String::new(),
    }
}

/// What a regex has to know about the text that it is for. A class with all
/// letters of Unicode takes long to compile, so that a text with few different
/// characters outside of ASCII gets just these.
pub(crate) enum Wide {
    Few(String),
    Any,
}

impl Wide {
    pub(crate) const NONE: Self = Self::Few(String::new());

    const MAX_FEW: usize = 64;
    // THREAT[TM-DOS-031]: `regex` takes memory for each class (6 KB for all
    // letters) before its size limits apply.
    const MAX_CLASSES_FEW: usize = 1000;
    const MAX_CLASSES_ANY: usize = 250;

    /// `None` when `pattern` has too many classes for `text`.
    pub(crate) fn of(text: &str, pattern: &str) -> Option<Self> {
        let classes = pattern.matches("[:").count();
        let mut few = String::new();
        for c in text.chars().filter(|c| !c.is_ascii()) {
            if few.contains(c) {
                continue;
            }
            if few.chars().count() == Self::MAX_FEW {
                return (classes <= Self::MAX_CLASSES_ANY).then_some(Self::Any);
            }
            few.push(c);
        }
        (classes <= Self::MAX_CLASSES_FEW).then_some(Self::Few(few))
    }

    /// Appends the class `name` to the inside of a `regex` bracket. `regex`
    /// refuses an unknown one.
    pub(crate) fn push_class(&self, out: &mut String, name: &str) {
        // Brackets of its own: a `-` behind the class is no range.
        out.push('[');
        out.push_str("[:");
        out.push_str(name);
        out.push_str(":]");
        match self {
            Self::Few(few) => out.extend(few.chars().filter(|&c| contains(name, c) == Some(true))),
            Self::Any => out.push_str(&wide_syntax(name)),
        }
        out.push(']');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chosen characters: `char` and `regex` have different Unicode versions.
    #[test]
    fn the_forms_agree() {
        let text: String = ('\0'..='\u{17f}')
            .chain("ςЯ日ひ한אّ€„“–… \u{301}\u{85}\u{2003}\u{2007}\u{2028}\u{3000}😀٣²Ⅷ".chars())
            .collect();
        for name in [
            "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct",
            "space", "upper", "xdigit",
        ] {
            for c in text.chars() {
                let one = c.to_string();
                let want = contains(name, c) == Some(true);
                for wide in [Wide::of(&one, name).unwrap(), Wide::Any] {
                    let mut re = String::from(r"\A[");
                    wide.push_class(&mut re, name);
                    re.push_str(r"]\z");
                    let found = regex::Regex::new(&re).unwrap().is_match(&one);
                    assert_eq!(found, want, "{name} {c:?} {re}");
                }
            }
        }
    }
}
