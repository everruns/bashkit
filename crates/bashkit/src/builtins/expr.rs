//! expr builtin - evaluate expressions
//!
//! Supports arithmetic, string, and comparison operations.

use async_trait::async_trait;

use super::limits::MAX_OPERAND_DEPTH;
use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// The expr builtin - evaluate expressions.
///
/// Usage: expr EXPRESSION
///
/// Arithmetic: expr ARG1 + ARG2, - , \* , / , %
/// Comparison: expr ARG1 = ARG2, != , < , > , <= , >=
/// String: expr length STRING, expr substr STRING POS LEN, expr match STRING REGEX
/// Pattern: expr STRING : REGEX
pub struct Expr;

#[async_trait]
impl Builtin for Expr {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: expr EXPRESSION\n       expr OPTION\n\nPrint the value of EXPRESSION to standard output.\n\n  ARG1 + ARG2\tarithmetic sum\n  ARG1 - ARG2\tarithmetic difference\n  ARG1 * ARG2\tarithmetic product\n  ARG1 / ARG2\tarithmetic quotient\n  ARG1 % ARG2\tarithmetic remainder\n  ARG1 = ARG2\tcomparison equal\n  ARG1 != ARG2\tcomparison not equal\n  ARG1 < ARG2\tcomparison less than\n  ARG1 > ARG2\tcomparison greater than\n  ARG1 <= ARG2\tcomparison less or equal\n  ARG1 >= ARG2\tcomparison greater or equal\n  ARG1 | ARG2\tlogical or\n  ARG1 & ARG2\tlogical and\n  length STRING\tlength of STRING\n  substr STRING POS LEN\tsubstring of STRING\n  index STRING CHARS\tindex of first CHAR in STRING\n  match STRING REGEX\tanchored pattern match\n  STRING : REGEX\tanchored pattern match\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("expr (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        if ctx.args.is_empty() {
            return Ok(ExecResult::err("expr: missing operand\n".to_string(), 2));
        }

        // GNU skips one leading `--` (`expr -- -5 + 1`).
        let operands = match ctx.args.first() {
            Some(first) if first == "--" => &ctx.args[1..],
            _ => ctx.args,
        };
        let args: Vec<&str> = operands.iter().map(|s| s.as_str()).collect();
        match evaluate(&args) {
            Ok(val) => {
                let exit_code = if is_null(&val) { 1 } else { 0 };
                Ok(ExecResult::with_code(format!("{}\n", val), exit_code))
            }
            Err(msg) => Ok(ExecResult::err(format!("expr: {}\n", msg), 2)),
        }
    }
}

/// Evaluate an expression with GNU expr's grammar, lowest precedence first:
/// `|`, `&`, comparisons, `+ -`, `* / %`, `:`, then primaries (keywords,
/// `( EXPR )`, `+ TOKEN`, plain strings). Every argument must be used:
/// leftovers are "syntax error: unexpected argument".
fn evaluate(args: &[&str]) -> std::result::Result<String, String> {
    if args.is_empty() {
        return Err("missing operand".to_string());
    }
    let mut p = ExprParser {
        args,
        pos: 0,
        depth: 0,
    };
    let value = p.or()?;
    if let Some(extra) = args.get(p.pos) {
        return Err(format!("syntax error: unexpected argument '{extra}'"));
    }
    Ok(value)
}

/// GNU's null(): empty, or an optionally negative run of zeros.
fn is_null(v: &str) -> bool {
    let digits = v.strip_prefix('-').unwrap_or(v);
    v.is_empty() || (!digits.is_empty() && digits.bytes().all(|b| b == b'0'))
}

/// An integer as GNU expr reads one: optional `-`, then digits only.
fn as_int(v: &str) -> Option<i64> {
    let digits = v.strip_prefix('-').unwrap_or(v);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse().ok()
}

fn int_arg(v: &str) -> std::result::Result<i64, String> {
    // A too-large integer still "looks like" one; GNU uses bignums.
    let digits = v.strip_prefix('-').unwrap_or(v);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse().map_err(|_| "integer overflow".to_string());
    }
    Err("non-integer argument".to_string())
}

struct ExprParser<'a> {
    args: &'a [&'a str],
    pos: usize,
    /// Open parentheses.
    depth: usize,
}

impl ExprParser<'_> {
    fn peek_is(&self, ops: &[&str]) -> Option<&'static str> {
        const ALL: [&str; 14] = [
            "|", "&", "=", "==", "!=", "<", "<=", ">", ">=", "+", "-", "*", "/", "%",
        ];
        let tok = *self.args.get(self.pos)?;
        if tok == ":" && ops.contains(&":") {
            return Some(":");
        }
        ALL.into_iter().find(|op| *op == tok && ops.contains(op))
    }

    fn or(&mut self) -> std::result::Result<String, String> {
        let mut left = self.and()?;
        while self.peek_is(&["|"]).is_some() {
            self.pos += 1;
            let right = self.and()?;
            left = if !is_null(&left) {
                left
            } else if !is_null(&right) {
                right
            } else {
                "0".to_string()
            };
        }
        Ok(left)
    }

    fn and(&mut self) -> std::result::Result<String, String> {
        let mut left = self.compare()?;
        while self.peek_is(&["&"]).is_some() {
            self.pos += 1;
            let right = self.compare()?;
            if is_null(&left) || is_null(&right) {
                left = "0".to_string();
            }
        }
        Ok(left)
    }

    fn compare(&mut self) -> std::result::Result<String, String> {
        let mut left = self.additive()?;
        while let Some(op) = self.peek_is(&["=", "==", "!=", "<", "<=", ">", ">="]) {
            self.pos += 1;
            let right = self.additive()?;
            let ord = match (as_int(&left), as_int(&right)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => left.as_str().cmp(right.as_str()),
            };
            let result = match op {
                "=" | "==" => ord.is_eq(),
                "!=" => ord.is_ne(),
                "<" => ord.is_lt(),
                "<=" => ord.is_le(),
                ">" => ord.is_gt(),
                _ => ord.is_ge(),
            };
            left = if result { "1" } else { "0" }.to_string();
        }
        Ok(left)
    }

    fn additive(&mut self) -> std::result::Result<String, String> {
        let mut left = self.multiplicative()?;
        while let Some(op) = self.peek_is(&["+", "-"]) {
            self.pos += 1;
            let right = self.multiplicative()?;
            let (a, b) = (int_arg(&left)?, int_arg(&right)?);
            let v = if op == "+" {
                a.checked_add(b)
            } else {
                a.checked_sub(b)
            };
            left = v.ok_or("integer overflow")?.to_string();
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> std::result::Result<String, String> {
        let mut left = self.matching()?;
        while let Some(op) = self.peek_is(&["*", "/", "%"]) {
            self.pos += 1;
            let right = self.matching()?;
            let (a, b) = (int_arg(&left)?, int_arg(&right)?);
            if op != "*" && b == 0 {
                return Err("division by zero".to_string());
            }
            // checked_* guard i64::MIN / -1 (overflow panic).
            let v = match op {
                "*" => a.checked_mul(b),
                "/" => a.checked_div(b),
                _ => a.checked_rem(b),
            };
            left = v.ok_or("integer overflow")?.to_string();
        }
        Ok(left)
    }

    fn matching(&mut self) -> std::result::Result<String, String> {
        let mut left = self.primary()?;
        while self.peek_is(&[":"]).is_some() {
            self.pos += 1;
            let right = self.primary()?;
            left = match_pattern(&left, &right)?;
        }
        Ok(left)
    }

    /// The next argument as a plain string (keyword operands).
    fn operand(&mut self, after: &str) -> std::result::Result<String, String> {
        match self.args.get(self.pos) {
            Some(v) => {
                self.pos += 1;
                Ok((*v).to_string())
            }
            None => Err(format!("syntax error: missing argument after '{after}'")),
        }
    }

    fn primary(&mut self) -> std::result::Result<String, String> {
        let Some(&tok) = self.args.get(self.pos) else {
            let last = self.pos.checked_sub(1).and_then(|i| self.args.get(i));
            return Err(match last {
                Some(last) => format!("syntax error: missing argument after '{last}'"),
                None => "syntax error".to_string(),
            });
        };
        self.pos += 1;
        match tok {
            "(" => {
                self.depth += 1;
                if self.depth > MAX_OPERAND_DEPTH {
                    return Err(format!(
                        "expression nested too deeply (max {MAX_OPERAND_DEPTH} levels)"
                    ));
                }
                let v = self.or()?;
                self.depth -= 1;
                if self.args.get(self.pos) != Some(&")") {
                    let last = self.args[self.pos - 1];
                    return Err(match self.args.get(self.pos) {
                        Some(got) => format!("syntax error: expecting ')' instead of '{got}'"),
                        None => format!("syntax error: expecting ')' after '{last}'"),
                    });
                }
                self.pos += 1;
                Ok(v)
            }
            ")" => Err("syntax error: unexpected ')'".to_string()),
            // `+ TOKEN` quotes a keyword or operator.
            "+" => self.operand("+"),
            "length" => {
                // TM-UNI-015: char count, not byte count.
                Ok(self.operand(tok)?.chars().count().to_string())
            }
            "match" => {
                let s = self.operand(tok)?;
                let re = self.operand(tok)?;
                match_pattern(&s, &re)
            }
            "index" => {
                let s = self.operand(tok)?;
                let chars = self.operand(tok)?;
                let at = s.chars().position(|c| chars.contains(c));
                Ok(at.map_or(0, |i| i + 1).to_string())
            }
            "substr" => {
                let s = self.operand(tok)?;
                let pos = self.operand(tok)?;
                let len = self.operand(tok)?;
                // GNU: a position or length that is not a positive integer
                // gives the empty string.
                let (Some(pos), Some(len)) = (as_int(&pos), as_int(&len)) else {
                    return Ok(String::new());
                };
                let count = s.chars().count() as i64;
                if pos < 1 || pos > count || len < 1 {
                    return Ok(String::new());
                }
                // TM-UNI-015: char-based slicing, not byte-based.
                Ok(s.chars()
                    .skip((pos - 1) as usize)
                    .take(len as usize)
                    .collect())
            }
            _ => Ok(tok.to_string()),
        }
    }
}

/// `STRING : REGEX`: a BRE anchored at the start of STRING. With a `\(...\)`
/// group the result is the first group's text (empty without a match),
/// otherwise the number of characters matched.
fn match_pattern(s: &str, pattern: &str) -> std::result::Result<String, String> {
    use super::grep_pattern::{Dialect, translate};
    use super::search_common::{
        FANCY_BACKTRACK_LIMIT, MAX_PATTERN_BYTES, REGEX_DFA_SIZE_LIMIT, REGEX_SIZE_LIMIT,
    };
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(super::grep_pattern::TOO_BIG.to_string());
    }
    let t = translate(pattern, Dialect::Basic, false, false, 0)?;
    let t = if t.backrefs {
        translate(pattern, Dialect::Basic, false, true, 0)?
    } else {
        t
    };
    // THREAT[TM-DOS-023]: shared size and backtrack limits.
    let re = fancy_regex::RegexBuilder::new(&format!("^(?s:{})", t.rust))
        .delegate_size_limit(REGEX_SIZE_LIMIT)
        .delegate_dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .map_err(|e| e.to_string())?;
    let caps = re.captures(s).map_err(|e| e.to_string())?;
    if t.groups > 0 {
        return Ok(caps
            .and_then(|c| c.get(1))
            .map_or(String::new(), |m| m.as_str().to_string()));
    }
    Ok(caps
        .and_then(|c| c.get(0))
        .map_or(0, |m| m.as_str().chars().count())
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn setup() -> (Arc<InMemoryFs>, PathBuf, HashMap<String, String>) {
        let fs = Arc::new(InMemoryFs::new());
        let cwd = PathBuf::from("/home/user");
        let variables = HashMap::new();
        fs.mkdir(&cwd, true).await.unwrap();
        (fs, cwd, variables)
    }

    // ==================== missing operand ====================

    #[tokio::test]
    async fn expr_missing_operand() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args: Vec<String> = vec![];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 2);
        assert!(result.stderr.contains("missing operand"));
    }

    // ==================== arithmetic ====================

    #[tokio::test]
    async fn expr_addition() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["3".to_string(), "+".to_string(), "4".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "7");
    }

    #[tokio::test]
    async fn expr_subtraction() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["10".to_string(), "-".to_string(), "3".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "7");
    }

    #[tokio::test]
    async fn expr_multiplication() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["6".to_string(), "*".to_string(), "7".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "42");
    }

    #[tokio::test]
    async fn expr_division() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["15".to_string(), "/".to_string(), "3".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "5");
    }

    #[tokio::test]
    async fn expr_modulo() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["17".to_string(), "%".to_string(), "5".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2");
    }

    #[tokio::test]
    async fn expr_division_by_zero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["5".to_string(), "/".to_string(), "0".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 2);
        assert!(result.stderr.contains("division by zero"));
    }

    #[tokio::test]
    async fn expr_modulo_by_zero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["5".to_string(), "%".to_string(), "0".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 2);
        assert!(result.stderr.contains("division by zero"));
    }

    #[tokio::test]
    async fn expr_non_integer_arithmetic() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["abc".to_string(), "+".to_string(), "1".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 2);
        assert!(result.stderr.contains("non-integer"));
    }

    // ==================== zero result gives exit code 1 ====================

    #[tokio::test]
    async fn expr_zero_result_exit_code_1() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["5".to_string(), "-".to_string(), "5".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1); // "0" result => exit code 1
        assert_eq!(result.stdout.trim(), "0");
    }

    // ==================== string comparison ====================

    #[tokio::test]
    async fn expr_string_equal() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), "=".to_string(), "hello".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn expr_string_not_equal() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), "!=".to_string(), "world".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn expr_string_equal_returns_zero_for_mismatch() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["a".to_string(), "=".to_string(), "b".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
        assert_eq!(result.exit_code, 1);
    }

    // ==================== comparison operators ====================

    #[tokio::test]
    async fn expr_less_than_numeric() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["3".to_string(), "<".to_string(), "10".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
    }

    #[tokio::test]
    async fn expr_greater_than_numeric() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["10".to_string(), ">".to_string(), "3".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
    }

    #[tokio::test]
    async fn expr_le_numeric() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["5".to_string(), "<=".to_string(), "5".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
    }

    #[tokio::test]
    async fn expr_ge_numeric() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["5".to_string(), ">=".to_string(), "3".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "1");
    }

    // ==================== string functions ====================

    #[tokio::test]
    async fn expr_length() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["length".to_string(), "hello".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "5");
    }

    #[tokio::test]
    async fn expr_length_empty() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["length".to_string(), "".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
        assert_eq!(result.exit_code, 1); // "0" => exit 1
    }

    #[tokio::test]
    async fn expr_substr() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec![
            "substr".to_string(),
            "hello".to_string(),
            "2".to_string(),
            "3".to_string(),
        ];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "ell");
    }

    #[tokio::test]
    async fn expr_substr_out_of_range() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec![
            "substr".to_string(),
            "hi".to_string(),
            "0".to_string(),
            "1".to_string(),
        ];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        // pos=0 is out of range (1-based)
        assert!(result.stdout.trim().is_empty());
    }

    #[tokio::test]
    async fn expr_index() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["index".to_string(), "hello".to_string(), "lo".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        // First occurrence of any char in "lo" in "hello" is 'l' at position 3 (1-based)
        assert_eq!(result.stdout.trim(), "3");
    }

    #[tokio::test]
    async fn expr_index_not_found() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["index".to_string(), "hello".to_string(), "xyz".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
    }

    // ==================== arithmetic overflow ====================

    /// i64::MIN / -1 (and % -1) overflow; must return a clean error, not panic.
    #[tokio::test]
    async fn expr_div_overflow_no_panic() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        for op in ["/", "%"] {
            let args = vec![
                "-9223372036854775808".to_string(),
                op.to_string(),
                "-1".to_string(),
            ];
            let ctx =
                Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
            let result = Expr.execute(ctx).await.unwrap();
            assert_eq!(result.exit_code, 2, "op {op} should error");
            assert!(
                result.stderr.contains("integer overflow"),
                "op {op}: expected overflow error, got {:?}", // debug-ok: test assertion
                result.stderr
            );
        }
    }

    // ==================== pattern matching ====================

    #[tokio::test]
    async fn expr_match_literal() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["match".to_string(), "hello".to_string(), "hel".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "3"); // 3 chars matched
    }

    #[tokio::test]
    async fn expr_colon_pattern() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), ":".to_string(), ".*".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "5"); // .* matches all 5 chars
    }

    #[tokio::test]
    async fn expr_colon_no_match() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), ":".to_string(), "xyz".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
    }

    // ==================== logical operators ====================

    #[tokio::test]
    async fn expr_or_left_nonzero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), "|".to_string(), "world".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "hello");
    }

    #[tokio::test]
    async fn expr_or_left_zero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["0".to_string(), "|".to_string(), "fallback".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "fallback");
    }

    #[tokio::test]
    async fn expr_and_both_nonzero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["hello".to_string(), "&".to_string(), "world".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "hello");
    }

    #[tokio::test]
    async fn expr_and_one_zero() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["0".to_string(), "&".to_string(), "world".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
    }

    // ==================== single value ====================

    #[tokio::test]
    async fn expr_single_value() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["42".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "42");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn expr_single_zero_value() {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args = vec!["0".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "0");
        assert_eq!(result.exit_code, 1); // "0" => falsy
    }

    // Issue #434: length should count chars, not bytes
    #[tokio::test]
    async fn test_length_multibyte_utf8() {
        let fs = Arc::new(crate::fs::InMemoryFs::new());
        let mut variables = HashMap::new();
        let mut cwd = std::path::PathBuf::from("/");
        let env = HashMap::new();
        // "café" = 4 chars but 5 bytes (é is 2 bytes)
        let args = vec!["length".to_string(), "café".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "4", "should count chars, not bytes");
    }

    // Issue #434: substr should use char-based slicing
    #[tokio::test]
    async fn test_substr_multibyte_utf8() {
        let fs = Arc::new(crate::fs::InMemoryFs::new());
        let mut variables = HashMap::new();
        let mut cwd = std::path::PathBuf::from("/");
        let env = HashMap::new();
        // "日本語" - extract first 2 chars
        let args = vec![
            "substr".to_string(),
            "日本語".to_string(),
            "1".to_string(),
            "2".to_string(),
        ];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(
            result.stdout.trim(),
            "日本",
            "should extract chars, not bytes"
        );
    }

    // Issue #434: match with capture groups should not slice on byte offsets
    #[tokio::test]
    async fn test_match_capture_group_multibyte_utf8() {
        let fs = Arc::new(crate::fs::InMemoryFs::new());
        let mut variables = HashMap::new();
        let mut cwd = std::path::PathBuf::from("/");
        let env = HashMap::new();
        let args = vec!["match".to_string(), "é".to_string(), "\\(.*\\)".to_string()];
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs.clone(), None);
        let result = Expr.execute(ctx).await.unwrap();
        assert_eq!(result.stdout.trim(), "é");
        assert_eq!(result.exit_code, 0);
    }

    // TM-INF-022: garbage expression stderr must not leak parser Debug shapes.
    #[tokio::test]
    async fn no_leak_garbage_expression() {
        let r = crate::builtins::debug_leak_check::run(r#"expr garbage / 0"#).await;
        crate::builtins::debug_leak_check::assert_no_leak(
            &r,
            "expr_garbage",
            &["ParseFloatError", "ParseIntError"],
        );
    }
}
