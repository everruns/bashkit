//! Shell patterns as regular expressions.
//!
//! Important decision (#3201): matching a pattern by recursion needs a step
//! budget, and running out of it gave a wrong answer with status 0
//! (`${s##*[0-9]}` on 24 KB removed nothing, `[[ $n == +([0-9]) ]]` was false
//! past some 24 digits). A regex automaton answers in linear time, so all but
//! the shortest values go through here. What cannot be translated (`!(...)`)
//! keeps the budgeted matcher, which reports running out.
//!
//! THREAT[TM-DOS-031]/[TM-DOS-127]: the regex engines used never backtrack,
//! and the size of a compiled pattern is capped.

use regex_automata::nfa::thompson::pikevm::PikeVM;
use regex_automata::util::syntax;
use regex_automata::{Anchored, Input, MatchKind};

use super::Interpreter;
use super::expansion::PatternAnchor;
use super::glob::PatternOpts;
use crate::char_class::Wide;

/// Values up to this many bytes are cheaper to match directly than to
/// compile a regex for.
pub(super) const MIN_VALUE: usize = 64;
const SIZE_LIMIT: usize = 1 << 20;
const MAX_NESTING: usize = 32;

/// `pat` as an unanchored regex. `None` when it does not translate.
fn translate(pat: &str, wide: &Wide, opts: PatternOpts, depth: usize) -> Option<String> {
    if depth > MAX_NESTING {
        return None;
    }
    let chars: Vec<char> = pat.chars().collect();
    let mut re = String::from("(?:");
    let mut buf = [0u8; 4];
    let mut i = 0;
    while i < chars.len() {
        // THREAT[TM-DOS-031]: one bracket can stand for hundreds of ranges,
        // and a regex of this length would not compile within its limit.
        if re.len() > SIZE_LIMIT {
            return None;
        }
        if opts.extglob
            && matches!(chars[i], '@' | '?' | '*' | '+' | '!')
            && chars.get(i + 1) == Some(&'(')
        {
            let tail: String = chars[i + 2..].iter().collect();
            if let Some((alts, rest)) = Interpreter::parse_extglob_pattern_list(&tail) {
                let quantifier = match chars[i] {
                    '@' => "",
                    '!' => return None,
                    '?' => "?",
                    '*' => "*",
                    _ => "+",
                };
                re.push_str("(?:");
                for (n, alt) in alts.iter().enumerate() {
                    if n > 0 {
                        re.push('|');
                    }
                    re.push_str(&translate(alt, wide, opts, depth + 1)?);
                }
                re.push(')');
                re.push_str(quantifier);
                i = chars.len() - rest.chars().count();
                continue;
            }
        }
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                re.push_str(&regex::escape(chars[i + 1].encode_utf8(&mut buf)));
                i += 2;
            }
            '*' => {
                re.push_str(".*");
                i += 1;
            }
            '?' => {
                re.push('.');
                i += 1;
            }
            '[' => match bracket(&chars, i, wide, opts.nocase) {
                Some((class, next)) => {
                    re.push_str(&class);
                    i = next;
                }
                None => {
                    re.push_str("\\[");
                    i += 1;
                }
            },
            c => {
                re.push_str(&regex::escape(c.encode_utf8(&mut buf)));
                i += 1;
            }
        }
    }
    re.push(')');
    Some(re)
}

fn compile(re: &str, nocase: bool) -> Option<regex::Regex> {
    regex::RegexBuilder::new(&format!("(?s){re}"))
        .case_insensitive(nocase)
        .size_limit(SIZE_LIMIT)
        .dfa_size_limit(SIZE_LIMIT)
        .build()
        .ok()
}

fn anchored(body: &str, anchor: PatternAnchor) -> String {
    match anchor {
        PatternAnchor::None => body.to_string(),
        PatternAnchor::Start => format!("\\A{body}"),
        PatternAnchor::End => format!("{body}\\z"),
    }
}

/// A regex that matches values `pat` matches as a whole.
pub(super) fn whole(pat: &str, wide: &Wide, opts: PatternOpts) -> Option<regex::Regex> {
    let body = translate(pat, wide, opts, 0)?;
    compile(&format!("\\A{body}\\z"), opts.nocase)
}

/// A regex for the matches of `pat` (without extglob), leftmost-longest.
pub(super) fn find(
    pat: &str,
    wide: &Wide,
    anchor: PatternAnchor,
    nocase: bool,
) -> Option<regex::Regex> {
    let opts = PatternOpts {
        nocase,
        extglob: false,
    };
    compile(&anchored(&translate(pat, wide, opts, 0)?, anchor), nocase)
}

/// Finds where a match starting at a given place ends. Alternations make the
/// `regex` crate prefer the first branch; the shell wants the longest.
struct EndFinder(PikeVM);

impl EndFinder {
    fn new(body: &str, nocase: bool) -> Option<Self> {
        PikeVM::builder()
            .configure(PikeVM::config().match_kind(MatchKind::All))
            .syntax(
                regex_automata::util::syntax::Config::new()
                    .dot_matches_new_line(true)
                    .case_insensitive(nocase),
            )
            .thompson(regex_automata::nfa::thompson::Config::new().nfa_size_limit(Some(SIZE_LIMIT)))
            .build(body)
            .ok()
            .map(Self)
    }

    fn end(&self, value: &str, start: usize, longest: bool) -> Option<usize> {
        let mut cache = self.0.create_cache();
        let input = Input::new(value)
            .range(start..)
            .anchored(Anchored::Yes)
            .earliest(!longest);
        self.0.find(&mut cache, input).map(|m| m.end())
    }
}

/// The ranges `${value/pat/rep}` replaces, by bash's scan: the longest match
/// at each place; an empty one counts, then one character is copied; never
/// at the end of a non-empty value.
pub(super) fn find_longest(
    value: &str,
    pat: &str,
    wide: &Wide,
    anchor: PatternAnchor,
    global: bool,
    opts: PatternOpts,
) -> Option<Vec<(usize, usize)>> {
    let body = translate(pat, wide, opts, 0)?;
    let re = compile(&anchored(&body, anchor), opts.nocase)?;
    if anchor == PatternAnchor::End {
        return Some(
            re.find(value)
                .map(|m| (m.start(), m.end()))
                .into_iter()
                .collect(),
        );
    }
    let ends = EndFinder::new(&body, opts.nocase)?;
    let mut ranges = Vec::new();
    let mut pos = 0;
    while pos <= value.len() {
        let Some(start) = re.find_at(value, pos).map(|m| m.start()) else {
            break;
        };
        if start == value.len() && !value.is_empty() {
            break;
        }
        let end = ends.end(value, start, true)?;
        ranges.push((start, end));
        if !global || anchor != PatternAnchor::None {
            break;
        }
        pos = if end > start {
            end
        } else {
            start + value[start..].chars().next().map_or(1, char::len_utf8)
        };
    }
    Some(ranges)
}

/// Where the part `${value#pat}` (and `##`, `%`, `%%`) removes ends or
/// starts. `Some(None)`: no match; `None`: does not translate.
pub(super) fn removal_cut(
    value: &str,
    pat: &str,
    wide: &Wide,
    prefix: bool,
    longest: bool,
    opts: PatternOpts,
) -> Option<Option<usize>> {
    let body = translate(pat, wide, opts, 0)?;
    if prefix {
        return Some(EndFinder::new(&body, opts.nocase)?.end(value, 0, longest));
    }
    // Greedy or lazy text in front decides which suffix is taken.
    let head = if longest { ".*?" } else { ".*" };
    let re = compile(&format!("\\A({head}){body}\\z"), opts.nocase)?;
    Some(re.captures(value).and_then(|c| c.get(1)).map(|m| m.end()))
}

/// `[...]` starting at `start` as a regex class, plus the index after it.
fn bracket(chars: &[char], start: usize, wide: &Wide, nocase: bool) -> Option<(String, usize)> {
    let mut i = start + 1;
    let negate = matches!(chars.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let first = i;
    let mut classes = String::new();
    let mut members = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == ']' && i > first {
            let not = if negate { "^" } else { "" };
            // As in bash, `nocasematch` does not change a class: `A` is not
            // in `[[:lower:]_]`. The other members get their case variants
            // here, so that the bracket as a whole can keep the case.
            let out = if nocase && !classes.is_empty() {
                let members = either_case(members);
                format!("(?-i:[{not}{members}{classes}])")
            } else {
                format!("[{not}{members}{classes}]")
            };
            return Some((out, i + 1));
        }
        if c == '[' && chars.get(i + 1) == Some(&':') {
            // THREAT[TM-DOS-031]: Scan POSIX class names directly on `chars`
            // with a bounded window (longest standard class is 6 chars) so
            // repeated unclosed `[:` sequences cannot cause O(N^3) freezes.
            let mut end_idx = None;
            let max_scan = (i + 2 + 16).min(chars.len());
            let mut k = i + 2;
            while k + 1 < max_scan {
                if chars[k] == ':' && chars[k + 1] == ']' {
                    end_idx = Some(k);
                    break;
                }
                if !chars[k].is_ascii_lowercase() {
                    break;
                }
                k += 1;
            }
            if let Some(end) = end_idx
                && end > i + 2
            {
                let name: String = chars[i + 2..end].iter().collect();
                wide.push_class(&mut classes, &name);
                i = end + 2;
                continue;
            }
        }
        let c = if c == '\\' && i + 1 < chars.len() {
            i += 1;
            chars[i]
        } else {
            c
        };
        // `c-e` range: only an unescaped `-` between two members. A
        // reversed range (`[z-a]`) matches nothing, as in bash.
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|n| *n != ']') {
            let mut j = i + 2;
            let end = if chars[j] == '\\' && j + 1 < chars.len() {
                j += 1;
                chars[j]
            } else {
                chars[j]
            };
            if c <= end {
                push_class_char(&mut members, c);
                members.push('-');
                push_class_char(&mut members, end);
            }
            i = j + 1;
            continue;
        }
        push_class_char(&mut members, c);
        i += 1;
    }
    None
}

/// The inside of a bracket with both cases of each member, for a regex that
/// keeps the case.
fn either_case(members: String) -> String {
    if members.is_empty() {
        return members;
    }
    // The parser applies `(?i)`; what it prints is a bracket or one character.
    let config = syntax::Config::new().case_insensitive(true);
    match syntax::parse_with(&format!("[{members}]"), &config) {
        Ok(parsed) => parsed.to_string(),
        Err(_) => members,
    }
}

fn push_class_char(out: &mut String, c: char) {
    if matches!(c, '\\' | ']' | '[' | '^' | '-' | '&' | '~') {
        out.push('\\');
    }
    out.push(c);
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXT: PatternOpts = PatternOpts {
        nocase: false,
        extglob: true,
    };

    #[test]
    fn whole_patterns() {
        for (pat, value, want) in [
            ("+([0-9])", "123", true),
            ("+([0-9])", "12a", false),
            ("@(a|b*)c", "bxxc", true),
            ("?(a)b", "b", true),
            ("*(ab|c)", "abcab", true),
            ("+(a", "+(a", true),
            ("[z-a]", "z", false),
            ("a\\*", "a*", true),
        ] {
            // `[z-a]` has no regex; the direct matcher answers it.
            if let Some(re) = whole(pat, &Wide::NONE, EXT) {
                assert_eq!(re.is_match(value), want, "{pat} {value}");
            }
        }
        assert!(whole("!(a)", &Wide::NONE, EXT).is_none());
    }

    #[test]
    fn matches_are_longest_whatever_the_alternation_order() {
        let find = |v, p| find_longest(v, p, &Wide::NONE, PatternAnchor::None, true, EXT).unwrap();
        assert_eq!(find("xabab", "@(a|ab)"), [(1, 3), (3, 5)]);
        assert_eq!(find("aab", "*(a)"), [(0, 2), (2, 2)]);
    }

    #[test]
    fn removal_takes_the_asked_length() {
        let cut = |p, prefix, longest| {
            removal_cut("a.b.c", p, &Wide::NONE, prefix, longest, EXT).unwrap()
        };
        assert_eq!(cut("*.", true, false), Some(2));
        assert_eq!(cut("*.", true, true), Some(4));
        assert_eq!(cut(".*", false, false), Some(3));
        assert_eq!(cut(".*", false, true), Some(1));
        assert_eq!(cut("@(a.b.|a.)", true, false), Some(2));
        assert_eq!(cut("x", false, true), None);
    }
}
