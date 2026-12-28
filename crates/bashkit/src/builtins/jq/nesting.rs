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

/// Something open in the program, with the operators seen inside it.
struct Level {
    kind: u8,
    operators: usize,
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
    let mut levels = vec![Level {
        kind: 0,
        operators: 0,
    }];
    // Operators in all levels; with their number this is the depth.
    let mut operators = 0;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        let top = levels.last_mut().expect("the first level stays");
        if top.kind == b'"' {
            match byte {
                b'"' => _ = levels.pop(),
                b'\\' if bytes.get(at) == Some(&b'(') => {
                    at += 1;
                    push(&mut levels, b'(');
                }
                b'\\' => at += 1,
                _ => {}
            }
        } else if byte == b'_' || byte == b'$' || byte == b'@' || byte.is_ascii_alphanumeric() {
            let start = at - 1;
            while at < bytes.len() && (bytes[at] == b'_' || bytes[at].is_ascii_alphanumeric()) {
                at += 1;
            }
            // `.if` and `{if: 1}` count as well, which only makes it stricter.
            match &bytes[start..at] {
                b"def" => push(&mut levels, DEF),
                b"if" => push(&mut levels, IF),
                b"end" if top.kind == IF => operators -= pop(&mut levels),
                b"and" | b"or" | b"elif" | b"try" | b"catch" | b"as" | b"label" | b"reduce"
                | b"foreach" => {
                    top.operators += 1;
                    operators += 1;
                }
                _ => {}
            }
        } else {
            match byte {
                b'#' => {
                    while at < bytes.len() && bytes[at] != b'\n' {
                        at += 1;
                    }
                }
                b'(' | b'[' | b'{' | b'"' => push(&mut levels, byte),
                b')' | b']' | b'}' => {
                    let open = match byte {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    if let Some(level) = levels.iter().rposition(|level| level.kind == open) {
                        while levels.len() > level {
                            operators -= pop(&mut levels);
                        }
                    }
                }
                b';' if top.kind == DEF => operators -= pop(&mut levels),
                // Arguments and object entries lie side by side.
                b';' | b',' if byte == b';' || top.kind == b'{' => {
                    operators -= std::mem::take(&mut top.operators);
                }
                b'|' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'=' | b'!' => {
                    top.operators += 1;
                    operators += 1;
                    // `//`, `|=` and `==` are one operator, `--` is two.
                    while byte != b'-' && at < bytes.len() && b"/=".contains(&bytes[at]) {
                        at += 1;
                    }
                }
                _ => {}
            }
        }
        if operators + levels.len() > limit {
            return true;
        }
    }
    false
}

fn push(levels: &mut Vec<Level>, kind: u8) {
    levels.push(Level { kind, operators: 0 });
}

/// Close the innermost level and return its operators.
fn pop(levels: &mut Vec<Level>) -> usize {
    levels.pop().map_or(0, |level| level.operators)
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
        ] {
            let program = |n: usize| repeated.repeat(n) + then + &closing.repeat(n);
            assert!(exceeds(&program(100), 100), "{repeated}");
            assert!(!exceeds(&program(20), 100), "{repeated}");
        }
        let elif = format!("if 1 then 1 {} else 1 end", "elif 1 then 1 ".repeat(100));
        assert!(exceeds(&elif, 100));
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
    fn unbalanced_programs_are_scanned() {
        for program in ["", ")", "\"", "\\", "\"\\", "\"\\(", "(]}", "end;", "é|é"] {
            assert!(!exceeds(program, 100), "{program}");
        }
        assert!(exceeds(&"(]".repeat(100), 100));
    }
}
