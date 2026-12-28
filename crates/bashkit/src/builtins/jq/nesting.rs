//! Limit how deeply a jq program nests, before it is parsed (TM-DOS-027).
//!
//! jaq lexes, parses, compiles, runs and frees a program by native recursion,
//! one or more frames per level of its syntax tree. That includes chains
//! without any bracket: `1, 2, 3` and `.a | .b | .c` are trees as deep as they
//! are long. This scan is a loop, and never reports less than the real depth.

/// Fits the stack of `on_evaluator_stack` several times over in debug builds.
#[cfg(not(target_family = "wasm"))]
const MAX_FILTER_NESTING: usize = 2000;
#[cfg(target_family = "wasm")]
const MAX_FILTER_NESTING: usize = 200;

/// What an operator or a level costs. A part of a path (`.a[0].b`) costs 1: jaq
/// recurses for it too, but takes less stack (4 KiB in a debug build).
const LEVEL: usize = 6;

/// Something open in the program, with the cost of the operators seen inside
/// it and of the path that is being read.
struct Level {
    kind: u8,
    operators: usize,
    path: usize,
}

const DEF: u8 = b'd';
const IF: u8 = b'i';

pub(super) fn check(program: &str) -> Result<(), String> {
    if exceeds(program, MAX_FILTER_NESTING) {
        return Err(format!(
            "jq: error: filter nesting limit ({MAX_FILTER_NESTING}) exceeded\n\
             jq: 1 compile error\n"
        ));
    }
    Ok(())
}

fn exceeds(program: &str, limit: usize) -> bool {
    let bytes = program.as_bytes();
    let mut levels = Vec::new();
    push(&mut levels, 0);
    // Cost of what all levels hold; with their number this is the depth.
    let mut cost = 0;
    // Whether a term comes next. There jaq reads `end` as a name, not as a
    // keyword: `if end then if end then ...` nests.
    let mut term_next = true;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        let top = levels.last_mut().expect("the first level stays");
        let starts_term = term_next;
        if byte.is_ascii() && !char::from(byte).is_whitespace() && byte != b'#' {
            term_next = b"([{,;:|+-*/%<>=!".contains(&byte);
            if starts_term {
                cost -= std::mem::take(&mut top.path);
            }
        }
        if top.kind == b'"' {
            match byte {
                b'"' => _ = levels.pop(),
                b'\\' if bytes.get(at) == Some(&b'(') => {
                    at += 1;
                    push(&mut levels, b'(');
                    term_next = true;
                }
                b'\\' => at += 1,
                _ => {}
            }
        } else if byte.is_ascii_digit() {
            // `1and 1`, `1e5and 1` and `1e5end` are a number and a keyword.
            let exponent = matches!(bytes.get(at), Some(b'e' | b'E'))
                && !bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic);
            at += usize::from(exponent);
        } else if byte == b'_' || byte == b'$' || byte == b'@' || byte.is_ascii_alphabetic() {
            let start = at - 1;
            while at < bytes.len() && (bytes[at] == b'_' || bytes[at].is_ascii_alphanumeric()) {
                at += 1;
            }
            let word = &bytes[start..at];
            term_next = matches!(
                word,
                b"def"
                    | b"if"
                    | b"then"
                    | b"elif"
                    | b"else"
                    | b"and"
                    | b"or"
                    | b"try"
                    | b"catch"
                    | b"as"
                    | b"label"
                    | b"reduce"
                    | b"foreach"
            );
            // `{if: 1}` counts as well, which only makes it stricter.
            match word {
                b"def" => push(&mut levels, DEF),
                b"if" => push(&mut levels, IF),
                b"end" if top.kind == IF && !starts_term => cost -= pop(&mut levels),
                b"and" | b"or" | b"elif" | b"try" | b"catch" | b"as" | b"label" | b"reduce"
                | b"foreach" => {
                    top.operators += LEVEL;
                    cost += LEVEL;
                }
                _ => {}
            }
        } else {
            match byte {
                // An odd number of backslashes at its end continues a comment.
                b'#' => loop {
                    let rest = &bytes[at.min(bytes.len())..];
                    let line = rest.split(|&byte| byte == b'\n').next().unwrap_or(rest);
                    at += line.len() + 1;
                    let line = line.strip_suffix(b"\r").unwrap_or(line);
                    if line.iter().rev().take_while(|&&byte| byte == b'\\').count() % 2 == 0 {
                        break;
                    }
                },
                // `.end` is a field, `..` a term.
                b'.' if bytes.get(at) == Some(&b'.') => at += 1,
                b'.' => {
                    top.path += 1;
                    cost += 1;
                    // A field starts with no digit: `.5and 1` is a number.
                    if !bytes.get(at).is_some_and(u8::is_ascii_digit) {
                        while at < bytes.len()
                            && (bytes[at] == b'_' || bytes[at].is_ascii_alphanumeric())
                        {
                            at += 1;
                        }
                    }
                }
                b'(' | b'[' | b'{' | b'"' => {
                    if byte == b'[' && !starts_term {
                        top.path += 1;
                        cost += 1;
                    }
                    push(&mut levels, byte);
                }
                b')' | b']' | b'}' => {
                    let open = match byte {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    if let Some(level) = levels.iter().rposition(|level| level.kind == open) {
                        while levels.len() > level {
                            cost -= pop(&mut levels);
                        }
                    }
                }
                b';' if top.kind == DEF => cost -= pop(&mut levels),
                // Arguments and object entries lie side by side.
                b';' | b',' if byte == b';' || top.kind == b'{' => {
                    cost -= std::mem::take(&mut top.operators);
                }
                b'|' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'=' | b'!' => {
                    top.operators += LEVEL;
                    cost += LEVEL;
                    // `//`, `|=` and `==` are one operator, `--` is two.
                    while byte != b'-' && at < bytes.len() && b"/=".contains(&bytes[at]) {
                        at += 1;
                    }
                }
                _ => {}
            }
        }
        if cost + levels.len() * LEVEL > limit * LEVEL {
            return true;
        }
    }
    false
}

fn push(levels: &mut Vec<Level>, kind: u8) {
    levels.push(Level {
        kind,
        operators: 0,
        path: 0,
    });
}

/// Close the innermost level and return the cost of what it holds.
fn pop(levels: &mut Vec<Level>) -> usize {
    levels.pop().map_or(0, |level| level.operators + level.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_to_nest_counts() {
        for (repeated, then, closing) in [
            ("(", "1", ")"),
            ("[", "1", "]"),
            ("{a: ", "1", "}"),
            ("\"\\(", "1", ")\""),
            ("1, ", "1", ""),
            (". | ", ".", ""),
            ("1 + ", "1", ""),
            ("1 // ", "1", ""),
            ("-", "1", ""),
            ("true and ", "1", ""),
            ("1 as $x | ", "1", ""),
            ("try ", "1", ""),
            ("if 1 then ", "1", " else 1 end"),
            ("def f: ", "1", "; f"),
            ("reduce 1 as $x (0; ", "1", ")"),
            ("1and ", "1", ""),
            ("1e5and ", "1", ""),
            (".5or ", "1", ""),
            ("if .end then ", "1", " end"),
            ("if end then ", "1", " end"),
            ("if 1 then if end + end then ", "1", " end end"),
            ("if a::end then ", "1", " end"),
            ("# \\\n\"\n(", "1", ")"),
            ("if \u{b}end then ", "1", " end"),
        ] {
            let program = |n: usize| repeated.repeat(n) + then + &closing.repeat(n);
            assert!(exceeds(&program(100), 100), "{repeated}");
            assert!(!exceeds(&program(20), 100), "{repeated}");
        }
        let elif = format!("if 1 then 1 {} else 1 end", "elif 1 then 1 ".repeat(100));
        assert!(exceeds(&elif, 100));
        let elif = format!("if 1 then 1e5{} end", "elif 1 then 1e5".repeat(100));
        assert!(exceeds(&elif, 100));
        assert!(!exceeds(&"if 1 then 1e5end | ".repeat(20), 100));
    }

    #[test]
    fn what_lies_side_by_side_does_not() {
        for program in [
            "def f($a; b): $a + 1; ".repeat(500) + "f(1; 2)",
            format!("{{{}}}", "a: 1, ".repeat(500)),
            format!("{}.", "# ((((\n".repeat(500)),
            format!("\"{}\"", "(,|+".repeat(500)),
            format!("f({})", "1 + 1; ".repeat(500)),
            format!(".{}", "[0]".repeat(500)),
            format!("[{}]", "(1 | 2) ".repeat(500)),
        ] {
            assert!(!exceeds(&program, 100), "{program:.40}");
        }
    }

    #[test]
    fn long_paths_count_a_little() {
        for (start, part) in [
            ("", ".a"),
            (".a", "[0]"),
            ("", ".\"a\""),
            ("$x", "[0:1]"),
            ("[1]", "[]?"),
            ("{a: 1}", ".end"),
        ] {
            let path = |n: usize| format!("{start}{}", part.repeat(n));
            assert!(exceeds(&path(600), 100), "{part}");
            assert!(!exceeds(&path(500), 100), "{part}");
            let sum = vec![path(300); 40].join(" + ");
            assert!(!exceeds(&sum, 100), "{part}");
        }
    }

    #[test]
    fn unbalanced_programs_are_scanned() {
        for program in ["", ")", "\"", "\\", "\"\\", "\"\\(", "(]}", "end;", "é|é"] {
            assert!(!exceeds(program, 100), "{program}");
        }
        assert!(exceeds(&"(]".repeat(100), 100));
    }
}
