//! Shared regex limits and caches for the search builtins (grep, rg, sed, awk).
//!
//! Extracted from duplicated code in grep.rs and rg.rs to provide a single
//! canonical implementation of common search operations.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use regex_automata::{Input, MatchKind, meta, util::captures::Captures};

use crate::builtins::limits::{RUNTIME_REGEX_CACHE_ENTRIES, RUNTIME_REGEX_RETAINED_SCRATCH_BYTES};
use crate::limits::{ExecutionBudget, LimitExceeded};

/// Default compiled-regex size limit (1 MB).
pub(crate) const REGEX_SIZE_LIMIT: usize = 1_000_000;

/// Default DFA budget (1 MB).
///
/// For `regex` this is `dfa_size_limit`, the lazy-DFA cache capacity. For
/// fancy-regex it is `delegate_dfa_size_limit`, which since 0.20.0 also sets
/// the lazy-DFA cache capacity; 0.20.0 additionally
/// enables `delegate_dfa_skip_cache_capacity_check` by default, so a value too
/// small for a pattern degrades instead of failing to compile.
pub(crate) const REGEX_DFA_SIZE_LIMIT: usize = 1_000_000;

/// Backtracking step cap for the fancy-regex (PCRE / `grep -P`) engine.
/// Bounds worst-case backtracking so a pathological pattern can't hang the
/// sandbox (mirrors `sed.rs`'s fallback limit; see TM-INF threat model).
pub(crate) const FANCY_BACKTRACK_LIMIT: usize = 1_000_000;

/// Compiled-regex size limit for a pattern that does not fit
/// [`REGEX_SIZE_LIMIT`] (10 MB). Its memory is leased from the execution
/// budget, so it can never add to what the host allowed.
const LARGE_REGEX_SIZE_LIMIT: usize = 10_000_000;

/// THREAT[TM-DOS-023]: Per-evaluator cache for regex operands compiled during
/// execution, preventing repeated compilation from consuming the CPU budget.
///
/// Both successful and failed compilations are retained. Entry count bounds
/// compiled programs; retained pattern text shares [`REGEX_SIZE_LIMIT`].
/// One execution-local search cache avoids rebuilding lazy-DFA state on each
/// match. Its retained heap is capped independently of the program entry count.
///
/// Decision (#3253): a repeat such as `([^/]{1,255}/){1,10}` is small in ASCII
/// and up to 100 times larger in Unicode, where every `[^/]` spells out UTF-8.
/// A pattern over the limit is therefore compiled again for ASCII text, which
/// gives the same answer when the text is ASCII, and else with a larger limit
/// under a lease. A pattern that is still too large is an error of the run:
/// "no match" would send `if` down the wrong branch.
#[derive(Default)]
pub(crate) struct RuntimeRegexCache {
    // Scripts without conditional regexes need no cache allocation, and the
    // cache does not enlarge every interpreter/async execution frame.
    state: Option<Box<RuntimeRegexState>>,
}

#[derive(Default)]
struct RuntimeRegexState {
    /// Programs that read any text, and the ones that read only ASCII.
    entries: HashMap<Arc<str>, Program>,
    ascii: HashMap<Arc<str>, Program>,
    insertion_order: VecDeque<(Arc<str>, bool)>,
    pattern_bytes: usize,
    // Keep the large engine cache out of the Interpreter's inline storage.
    scratch: Option<Box<RegexScratch>>,
    #[cfg(test)]
    compile_count: usize,
}

type Program = std::result::Result<meta::Regex, RegexFailure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegexFailure {
    Invalid,
    TooLarge,
}

/// What a `[[ text =~ pattern ]]` came to.
pub(crate) enum RuntimeRegexMatch {
    Matched(Captures),
    NoMatch,
    /// The pattern is not a regular expression.
    Invalid,
}

struct RegexScratch {
    pattern: Arc<str>,
    ascii: bool,
    cache: meta::Cache,
}

fn compile_runtime(pattern: &str, ascii: bool, size_limit: usize) -> Program {
    // Match regex::RegexBuilder's string defaults and existing caps.
    meta::Regex::builder()
        .configure(
            meta::Regex::config()
                .match_kind(MatchKind::LeftmostFirst)
                .utf8_empty(!ascii)
                .nfa_size_limit(Some(size_limit))
                .hybrid_cache_capacity(REGEX_DFA_SIZE_LIMIT),
        )
        .syntax(
            regex_automata::util::syntax::Config::new()
                .utf8(!ascii)
                .unicode(!ascii),
        )
        .build(pattern)
        .map_err(|e| {
            if e.size_limit().is_some() {
                RegexFailure::TooLarge
            } else {
                RegexFailure::Invalid
            }
        })
}

/// A count above `RE_DUP_MAX`, which makes a pattern invalid in glibc.
fn repeats_too_often(pattern: &str) -> bool {
    const RE_DUP_MAX: u32 = 0x7fff;
    let mut rest = pattern.as_bytes();
    loop {
        rest = match rest {
            [] => return false,
            [b'\\', _, after @ ..] => after,
            // `]` right after `[` or `[^` belongs to the brackets.
            [b'[', after @ ..] => {
                let after = after.strip_prefix(b"^").unwrap_or(after);
                match after.iter().skip(1).position(|&b| b == b']') {
                    Some(end) => &after[end + 2..],
                    None => return false,
                }
            }
            [b'{', after @ ..] => {
                let end = after.iter().position(|&b| b == b'}').unwrap_or(0);
                let counts = std::str::from_utf8(&after[..end]).unwrap_or_default();
                let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
                if counts
                    .split(',')
                    .any(|n| digits(n) && n.parse::<u32>().map_or(true, |n| n > RE_DUP_MAX))
                {
                    return true;
                }
                after
            }
            [_, after @ ..] => after,
        };
    }
}

impl RuntimeRegexCache {
    /// Search `text` for `pattern`. `Err` means the pattern needs more memory
    /// than the limits allow, so the answer is not known.
    pub(crate) fn search(
        &mut self,
        pattern: &str,
        text: &str,
        budget: &ExecutionBudget,
    ) -> std::result::Result<RuntimeRegexMatch, LimitExceeded> {
        if pattern.len() > REGEX_SIZE_LIMIT {
            return Err(too_large());
        }
        if repeats_too_often(pattern) {
            return Ok(RuntimeRegexMatch::Invalid);
        }
        let state = self.state.get_or_insert_with(Default::default);
        let mut failure = match state.search(pattern, text, false) {
            Ok(found) => return Ok(found),
            Err(failure) => failure,
        };
        if failure == RegexFailure::TooLarge && text.is_ascii() {
            failure = match state.search(pattern, text, true) {
                Ok(found) => return Ok(found),
                // `[é]` has no ASCII form, though the pattern is valid.
                Err(_) => RegexFailure::TooLarge,
            };
        }
        match failure {
            RegexFailure::Invalid => Ok(RuntimeRegexMatch::Invalid),
            RegexFailure::TooLarge => search_large(pattern, text, budget),
        }
    }

    #[cfg(test)]
    pub(crate) fn compile_count(&self) -> usize {
        self.state.as_ref().map_or(0, |state| state.compile_count)
    }
}

fn too_large() -> LimitExceeded {
    LimitExceeded::Memory(format!(
        "regular expression in [[ =~ ]] needs more than {LARGE_REGEX_SIZE_LIMIT} bytes"
    ))
}

/// One search with a program over [`REGEX_SIZE_LIMIT`]. It is not retained:
/// a lease held by a cache would be missing from the rest of the script.
/// THREAT[TM-DOS-023]: compile time is charged as work, so a loop over such a
/// pattern ends at the work limit; memory is leased before the search.
fn search_large(
    pattern: &str,
    text: &str,
    budget: &ExecutionBudget,
) -> std::result::Result<RuntimeRegexMatch, LimitExceeded> {
    // Building needs about four times the program (measured), before its real
    // size is known.
    budget.consume_work((LARGE_REGEX_SIZE_LIMIT / 1024) as u64)?;
    let ascii = text.is_ascii();
    let mut program = compile_runtime(pattern, ascii, LARGE_REGEX_SIZE_LIMIT);
    if ascii && program.is_err() {
        program = compile_runtime(pattern, false, LARGE_REGEX_SIZE_LIMIT);
    }
    let regex = program.map_err(|_| too_large())?;
    let _lease = budget.lease_bytes(regex.memory_usage())?;
    let mut captures = regex.create_captures();
    regex.search_captures_with(&mut regex.create_cache(), &Input::new(text), &mut captures);
    Ok(if captures.is_match() {
        RuntimeRegexMatch::Matched(captures)
    } else {
        RuntimeRegexMatch::NoMatch
    })
}

impl RuntimeRegexState {
    fn search(
        &mut self,
        pattern: &str,
        text: &str,
        ascii: bool,
    ) -> std::result::Result<RuntimeRegexMatch, RegexFailure> {
        self.compile(pattern, ascii);
        let programs = if ascii { &self.ascii } else { &self.entries };
        let (key, regex) = programs
            .get_key_value(pattern)
            .ok_or(RegexFailure::Invalid)?;
        let regex = regex.as_ref().map_err(|failure| *failure)?;
        if self
            .scratch
            .as_ref()
            .is_none_or(|scratch| scratch.ascii != ascii || *scratch.pattern != **key)
        {
            // Release the old cache before allocating another: at most one
            // scratch buffer is live, including when patterns alternate.
            self.scratch = None;
            self.scratch = Some(Box::new(RegexScratch {
                pattern: Arc::clone(key),
                ascii,
                cache: regex.create_cache(),
            }));
        }
        let mut captures = regex.create_captures();
        let scratch = self.scratch.as_mut().expect("prepared regex scratch");
        regex.search_captures_with(&mut scratch.cache, &Input::new(text), &mut captures);
        // THREAT[TM-DOS-023]: retention cannot multiply the engine's scratch
        // allowance by the number of cached programs or executor threads.
        if scratch.cache.memory_usage() > RUNTIME_REGEX_RETAINED_SCRATCH_BYTES {
            self.scratch = None;
        }
        Ok(if captures.is_match() {
            RuntimeRegexMatch::Matched(captures)
        } else {
            RuntimeRegexMatch::NoMatch
        })
    }

    fn compile(&mut self, pattern: &str, ascii: bool) {
        let programs = if ascii { &self.ascii } else { &self.entries };
        if programs.contains_key(pattern) {
            return;
        }
        // Drop scratch before compiling. Even if a formerly active pattern
        // was evicted and is recompiled, no stale program/cache pair survives.
        self.scratch = None;
        #[cfg(test)]
        {
            self.compile_count += 1;
        }
        let program = compile_runtime(pattern, ascii, REGEX_SIZE_LIMIT);
        while self.entries.len() + self.ascii.len() >= RUNTIME_REGEX_CACHE_ENTRIES
            || self.pattern_bytes + pattern.len() > REGEX_SIZE_LIMIT
        {
            let Some((oldest, ascii)) = self.insertion_order.pop_front() else {
                break;
            };
            self.pattern_bytes -= oldest.len();
            if ascii {
                self.ascii.remove(oldest.as_ref());
            } else {
                self.entries.remove(oldest.as_ref());
            }
        }
        let key: Arc<str> = Arc::from(pattern);
        self.pattern_bytes += key.len();
        self.insertion_order.push_back((Arc::clone(&key), ascii));
        let programs = if ascii {
            &mut self.ascii
        } else {
            &mut self.entries
        };
        programs.insert(key, program);
    }
}

/// THREAT[TM-DOS-167]: longest pattern text that may be compiled. Parsing takes
/// some 400 bytes for each character before the size limit of the program is
/// checked. A character takes at least 50 bytes of the program, so a longer
/// pattern would not compile either.
pub(crate) const MAX_PATTERN_BYTES: usize = REGEX_SIZE_LIMIT / 4;

/// What a compiled `pattern` may hold, from its text: counted repetition copies
/// what it repeats, and Unicode classes are tables. Measured against `regex`
/// 1.x; the size limit bounds the program, and its caches about double that.
pub(crate) fn compiled_regex_bytes(pattern: &str) -> usize {
    const BASE: usize = 3_000;
    const CHAR: usize = 64;
    const CLASS: usize = 4_000;
    const UNICODE_CLASS: usize = 60_000;
    const MOST: usize = 2 * REGEX_SIZE_LIMIT;
    // Cost of each open group; `last` is the atom a `{n}` would repeat.
    let mut groups = vec![0usize];
    let mut last = 0usize;
    let bytes = pattern.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let next = bytes.get(at + 1).copied().unwrap_or(0);
        let mut atom = CHAR;
        match bytes[at] {
            // `\(`, `\)` and `\{` are the operators of a basic pattern.
            b'\\' if !matches!(next, b'(' | b')' | b'{' | b'}') => {
                at += 1;
                match next {
                    b'w' | b'W' => atom = UNICODE_CLASS,
                    b'd' | b'D' | b's' | b'S' | b'b' | b'p' | b'P' => atom = 2 * CLASS,
                    _ => {}
                }
            }
            b'\\' => {
                at += 1;
                continue;
            }
            b'.' => atom = CLASS,
            b'[' => {
                let body = &bytes[at + 1..];
                // `]` right after `[` or `[^` belongs to the brackets.
                let skip = 1 + usize::from(body.first() == Some(&b'^'));
                let len = body
                    .iter()
                    .skip(skip)
                    .position(|b| *b == b']')
                    .map_or(body.len(), |end| end + skip);
                atom = CLASS + CHAR * len;
                at += len;
            }
            b'(' => {
                groups.push(0);
                last = 0;
                at += 1;
                continue;
            }
            b')' if groups.len() > 1 => atom += groups.pop().unwrap_or(0),
            b'{' => {
                let counts = &bytes[at + 1..];
                let end = counts.iter().position(|b| *b == b'}').unwrap_or(0);
                let counts = &counts[..end];
                let most = counts
                    .strip_suffix(b"\\")
                    .unwrap_or(counts)
                    .split(|b| *b == b',')
                    .filter_map(|n| std::str::from_utf8(n).ok()?.parse::<usize>().ok())
                    .max();
                // One copy is counted already.
                atom = last.saturating_mul(most.unwrap_or(1).saturating_sub(1));
                at += if most.is_some() { end + 1 } else { 0 };
                last = last.saturating_add(atom);
                if let Some(group) = groups.last_mut() {
                    *group = group.saturating_add(atom);
                }
                at += 1;
                continue;
            }
            _ => {}
        }
        last = atom;
        if let Some(group) = groups.last_mut() {
            *group = group.saturating_add(atom);
        }
        at += 1;
    }
    groups
        .into_iter()
        .fold(BASE, usize::saturating_add)
        .min(MOST)
}

/// Build a regex over raw bytes with enforced size limits.
pub(crate) fn build_bytes_regex(
    pattern: &str,
) -> std::result::Result<regex::bytes::Regex, regex::Error> {
    regex::bytes::RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .build()
}

/// Build a regex with enforced size limits and optional case-insensitivity.
pub(crate) fn build_regex_opts(
    pattern: &str,
    case_insensitive: bool,
) -> std::result::Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_above_the_posix_limit_is_invalid() {
        for pattern in ["a{32768}", "a{1,40000}", "a{99999999999}", "[]{]a{40000,}"] {
            assert!(repeats_too_often(pattern), "{pattern}");
        }
        for pattern in [
            "a{32767}",
            "[a{40000}]",
            "a\\{40000}",
            "a{x40000}",
            "a{",
            "[a",
            "",
        ] {
            assert!(!repeats_too_often(pattern), "{pattern}");
        }
    }
    use crate::limits::ExecutionLimits;

    fn budget() -> ExecutionBudget {
        ExecutionBudget::new(&ExecutionLimits::default(), Default::default())
    }

    impl RuntimeRegexCache {
        /// `None` for an invalid pattern, `Some(None)` for no match.
        fn captures(&mut self, pattern: &str, text: &str) -> Option<Option<Captures>> {
            match self.search(pattern, text, &budget()).expect("limit") {
                RuntimeRegexMatch::Matched(captures) => Some(Some(captures)),
                RuntimeRegexMatch::NoMatch => Some(None),
                RuntimeRegexMatch::Invalid => None,
            }
        }
    }

    /// #3253: a pattern that is large only in Unicode still answers, and one
    /// that is too large either way is an error, never "no match".
    #[test]
    fn large_repeats_answer_or_fail_loudly() {
        let path = "aaaaaaaaaa/bbbbbbbbbb/cccccccccc/";
        let mut cache = RuntimeRegexCache::default();
        for count in [3, 10, 40] {
            for class in ["[^/]", ".", r"\w"] {
                let pattern = format!("^({class}{{1,255}}/){{1,{count}}}$");
                for (text, matches) in [
                    (path.to_string(), true),
                    (format!("é{path}"), true),
                    (path.trim_end_matches('/').to_string(), false),
                ] {
                    // In Unicode, `\w` and 10 repeats or more can pass 10 MB.
                    match cache.search(&pattern, &text, &budget()) {
                        Ok(RuntimeRegexMatch::Matched(_)) => assert!(matches, "{pattern} {text}"),
                        Ok(RuntimeRegexMatch::NoMatch) => assert!(!matches, "{pattern} {text}"),
                        Ok(RuntimeRegexMatch::Invalid) => panic!("{pattern} is valid"),
                        Err(_) => {
                            let large = count > 3 || class == r"\w";
                            assert!(large && !text.is_ascii(), "{pattern} {text}");
                        }
                    }
                }
            }
        }
        let caps = cache
            .captures("^([^/]{1,255}/){1,10}$", path)
            .unwrap()
            .unwrap();
        assert_eq!(caps.get_group(1).unwrap().range(), 22..33);
        assert!(
            cache
                .search("^(a{1,1000}){1,1000}", "a", &budget())
                .is_err()
        );
        assert!(
            cache
                .search(&"x".repeat(REGEX_SIZE_LIMIT + 1), "x", &budget())
                .is_err()
        );
    }

    /// THREAT[TM-DOS-023]: a large program is leased, so a host with a small
    /// live limit gets an error, not the memory use.
    #[test]
    fn large_program_is_charged_to_the_budget() {
        let small = ExecutionLimits::default().max_live_intermediate_bytes(1_000_000);
        let small = ExecutionBudget::new(&small, Default::default());
        let mut cache = RuntimeRegexCache::default();
        let pattern = "^([^/]{1,255}/){1,10}$";
        assert!(cache.search(pattern, "é/", &small).is_err());
        let normal = budget();
        for _ in 0..3 {
            assert!(cache.search(pattern, "é/", &normal).is_ok());
        }
    }

    #[test]
    fn runtime_regex_cache_retains_failures_and_bounds_entries() {
        let mut cache = RuntimeRegexCache::default();
        assert!(cache.captures("[", "").is_none());
        assert!(cache.captures("[", "").is_none());

        for i in 0..=RUNTIME_REGEX_CACHE_ENTRIES {
            assert!(cache.captures(&format!("^value{i}$"), "").is_some());
        }

        assert_eq!(cache.compile_count(), RUNTIME_REGEX_CACHE_ENTRIES + 2);
        let state = cache.state.as_ref().unwrap();
        assert_eq!(state.entries.len(), RUNTIME_REGEX_CACHE_ENTRIES);
        assert!(state.pattern_bytes <= REGEX_SIZE_LIMIT);
    }

    #[test]
    fn runtime_captures_preserve_string_regex_semantics() {
        let mut cache = RuntimeRegexCache::default();
        for pattern in [
            r#""id":([0-9]+)"#,
            r"^(a)?(b+)$",
            r"(?i)(hello)",
            r"(é|😀)(.)?",
            r"\b(\w+)\b",
            r"(?m)^(.*)$",
            r"",
            r"a|ab",
            r"[",
            r"(?-u:\xFF)",
        ] {
            let ordinary = build_regex_opts(pattern, false).ok();
            for _ in 0..3 {
                for haystack in [
                    "",
                    "ab",
                    "bbb",
                    "HELLO",
                    "é😀",
                    "first\nlast",
                    r#"{"id":123}"#,
                ] {
                    let expected = ordinary.as_ref().map(|re| {
                        re.captures(haystack).map(|caps| {
                            caps.iter()
                                .map(|m| m.map(|m| (m.start(), m.end())))
                                .collect::<Vec<_>>()
                        })
                    });
                    let actual = cache.captures(pattern, haystack).map(|found| {
                        found.map(|caps| {
                            caps.iter()
                                .map(|m| m.map(|m| (m.start, m.end)))
                                .collect::<Vec<_>>()
                        })
                    });
                    assert_eq!(actual, expected, "pattern={pattern}, haystack={haystack}");
                    assert!(
                        cache
                            .state
                            .as_ref()
                            .unwrap()
                            .scratch
                            .as_ref()
                            .is_none_or(|scratch| {
                                scratch.cache.memory_usage() <= RUNTIME_REGEX_RETAINED_SCRATCH_BYTES
                            })
                    );
                }
            }
        }
    }

    #[test]
    fn runtime_scratch_handles_switches_and_recompiled_evicted_patterns() {
        let mut cache = RuntimeRegexCache::default();
        for (pattern, haystack, expected) in [
            (r"^(\d+)$", "42", (0, 2)),
            (r"^(x)(y)$", "xy", (0, 1)),
            (r"^(\d+)$", "987", (0, 3)),
        ] {
            let caps = cache.captures(pattern, haystack).unwrap().unwrap();
            let group = caps.get_group(1).unwrap();
            assert_eq!((group.start, group.end), expected);
        }
        assert_eq!(cache.compile_count(), 2);
        for index in 0..RUNTIME_REGEX_CACHE_ENTRIES {
            assert!(cache.captures(&format!("[invalid{index}"), "").is_none());
        }
        assert!(
            !cache
                .state
                .as_ref()
                .unwrap()
                .entries
                .contains_key(r"^(\d+)$")
        );
        let caps = cache.captures(r"^(\d+)$", "1234").unwrap().unwrap();
        assert_eq!(caps.get_group(1).unwrap().range(), 0..4);
    }

    #[test]
    fn runtime_large_search_releases_scratch_but_keeps_compiled_program() {
        let mut cache = RuntimeRegexCache::default();
        let pattern = r"(?:a?){1000}";
        for haystack in ["", "a", "aaaa"] {
            let caps = cache.captures(pattern, haystack).unwrap().unwrap();
            assert_eq!(caps.get_match().unwrap().range(), 0..haystack.len());
            assert!(
                cache.state.as_ref().unwrap().scratch.is_none(),
                "oversized search heap must not be retained"
            );
        }
        assert_eq!(cache.compile_count(), 1);
    }

    #[test]
    fn regex_estimate_follows_the_compiled_size() {
        for pattern in [
            "a",
            "abcdefghij",
            "[0-9]+",
            r"\w+\s+\w+",
            r"\d{4}-\d{2}-\d{2}",
            "a{1000}",
            "(a{1,500}7){1,20}",
            r"\w{15}",
            "^[^:]+:[^:]+:",
            "((ab|cd){1,9}x){5}",
        ] {
            let real = meta::Regex::new(pattern).unwrap().memory_usage();
            let estimate = compiled_regex_bytes(pattern);
            assert!(estimate * 3 > real, "{pattern}: {estimate} for {real}");
            assert!(
                estimate < 12 * real + 40_000,
                "{pattern}: {estimate} for {real}"
            );
        }
        // Basic syntax, and text that is not a pattern at all.
        assert!(compiled_regex_bytes(r"\(a\{1,500\}7\)\{1,20\}") > 500_000);
        for odd in [
            "",
            "[",
            "(",
            ")",
            "{",
            "{9",
            "\\",
            "a{,}",
            "a{99999999999999999999}",
        ] {
            assert!(compiled_regex_bytes(odd) < 20_000, "{odd}");
        }
    }
}
