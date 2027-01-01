//! Arithmetic expansion and evaluation (`$(( ))`, `(( ))`, `let`).
//!
//! Important decisions:
//! - Two phases, as in bash: `$`-expansion is textual (`$x`, `${..}`, `$1`),
//!   then a tokenizer + precedence-climbing parser (bash `expr.c` grammar)
//!   evaluates the result. Bare identifiers are looked up while parsing and
//!   their values evaluated recursively as expressions.
//! - Evaluation never mutates the interpreter: assignments land in an overlay
//!   (so `x=5, x+1` sees 5) and are returned as an ordered write list. `&mut`
//!   callers apply the writes; read-only callers drop them.
//! - Errors (division by 0, syntax errors, bad subscripts, bad numbers) are
//!   real errors. `$((..))` turns them into a line abort (bash DISCARD),
//!   `((..))`/`let` into status 1. Read-only call sites record the error in
//!   `arith_error` and the command boundary aborts the line.
//! - Integers wrap at 64 bits; shift counts are masked to 0..63 (x86 / bash).
//! - THREAT[TM-DOS-026]: recursion depth (`MAX_ARITHMETIC_DEPTH`) and fuel
//!   (`MAX_ARITHMETIC_EXPANSION_FUEL`) are shared by textual dollar expansion,
//!   subscript evaluation, and recursive variable evaluation. Check before
//!   expansion. The budget lives in the interpreter: a value read during an
//!   evaluation can start another one (a nameref to `a[z]`, where `z` is that
//!   nameref), and that one must continue with what is left.
//! - Expanded expression/key buffers enforce the byte cap and reserve shared
//!   live-memory capacity before growth. Each append charges work and checks
//!   cancellation/deadline, including borrowed scalar substitutions.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// One assignment performed while evaluating: `(name, key, value)`.
/// `key` is `None` for scalars, the decimal index for indexed arrays, and the
/// key for associative arrays.
pub(super) type ArithWrite = (String, Option<String>, String);

/// Marker appended where [`diag_echo`] cut source text short.
pub(super) const TRUNCATION_MARKER: &str = "...";

/// Bound a run of script text that is about to be named in a diagnostic.
///
/// THREAT[TM-INF-022]: arithmetic errors echo the expression and the unparsed
/// rest, both straight from the script. Real bash prints them whole, which for
/// a long expression puts the diagnostic over bashkit's 1 KiB budget (L-ARITH-002);
/// truncating each fragment keeps the explanatory text that follows it.
pub(super) fn diag_echo(src: &str) -> std::borrow::Cow<'_, str> {
    if src.len() <= Interpreter::MAX_ARITHMETIC_DIAG_ECHO {
        return std::borrow::Cow::Borrowed(src);
    }
    let end = src.floor_char_boundary(Interpreter::MAX_ARITHMETIC_DIAG_ECHO);
    std::borrow::Cow::Owned(format!("{}{TRUNCATION_MARKER}", &src[..end]))
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(String),
    Ident(String, Option<String>),
    Op(&'static str),
    LParen,
    RParen,
    Eof,
}

const ARITH_OPS: &[&str] = &[
    "<<=", ">>=", "**", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=",
    "*=", "/=", "%=", "&=", "^=", "|=", "+", "-", "*", "/", "%", "<", ">", "!", "~", "&", "^", "|",
    "?", ":", "=", ",",
];

fn tokenize(src: &str) -> std::result::Result<Vec<(Tok, usize)>, (String, usize)> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // A backslash-newline line continuation is removed, as in the
        // shell's own word reading.
        if c == b'\\' && bytes.get(i + 1) == Some(&b'\n') {
            i += 2;
            continue;
        }
        let start = i;
        if c.is_ascii_digit() {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'#' | b'@' | b'_'))
            {
                i += 1;
            }
            toks.push((Tok::Num(src[start..i].to_string()), start));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let name = src[start..i].to_string();
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut sub = None;
            if j < bytes.len() && bytes[j] == b'[' {
                let mut depth = 0usize;
                let mut k = j;
                let mut end = None;
                while k < bytes.len() {
                    match bytes[k] {
                        // An expanded key: every character is escaped.
                        b'\\' => k += 1,
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(k);
                                break;
                            }
                        }
                        _ => {}
                    }
                    k += 1;
                }
                let Some(end) = end else {
                    return Err(("bad array subscript".to_string(), start));
                };
                sub = Some(src[j + 1..end].to_string());
                i = end + 1;
            }
            toks.push((Tok::Ident(name, sub), start));
            continue;
        }
        if c == b'(' {
            toks.push((Tok::LParen, start));
            i += 1;
            continue;
        }
        if c == b')' {
            toks.push((Tok::RParen, start));
            i += 1;
            continue;
        }
        let rest = &src[i..];
        match ARITH_OPS.iter().find(|op| rest.starts_with(**op)) {
            Some(op) => {
                toks.push((Tok::Op(op), start));
                i += op.len();
            }
            None => {
                return Err((
                    "syntax error: invalid arithmetic operator".to_string(),
                    start,
                ));
            }
        }
    }
    toks.push((Tok::Eof, src.len()));
    Ok(toks)
}

/// Parse an integer constant the way bash does: `0x` hex, leading-0 octal,
/// `base#digits` (2..64), decimal otherwise. Overflow wraps.
pub(super) fn parse_arith_number(s: &str) -> std::result::Result<i64, String> {
    let (base, digits): (u32, &str) =
        if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            (16, rest)
        } else if let Some(hash) = s.find('#') {
            // bash reads the base as a decimal number: `02#1`, `0#1` are not.
            if s.starts_with('0') {
                return Err("invalid number".to_string());
            }
            let base = s[..hash]
                .parse::<u32>()
                .ok()
                .filter(|b| (2..=64).contains(b))
                .ok_or_else(|| "invalid arithmetic base".to_string())?;
            (base, &s[hash + 1..])
        } else if s.len() > 1 && s.starts_with('0') {
            (8, &s[1..])
        } else {
            (10, s)
        };
    if digits.is_empty() && base != 8 {
        return Err("invalid integer constant".to_string());
    }
    let mut val: i64 = 0;
    for ch in digits.chars() {
        let d = match ch {
            '0'..='9' => ch as u32 - '0' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 10,
            'A'..='Z' if base > 36 => ch as u32 - 'A' as u32 + 36,
            'A'..='Z' => ch as u32 - 'A' as u32 + 10,
            '@' => 62,
            '_' => 63,
            _ => return Err("invalid number".to_string()),
        };
        if d >= base {
            return Err("value too great for base".to_string());
        }
        val = val.wrapping_mul(base as i64).wrapping_add(d as i64);
    }
    Ok(val)
}

fn wrapping_ipow(mut base: i64, mut exp: i64) -> i64 {
    let mut acc: i64 = 1;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = acc.wrapping_mul(base);
        }
        base = base.wrapping_mul(base);
        exp >>= 1;
    }
    acc
}

/// A resolved assignment target.
struct LValue {
    name: String,
    key: Option<String>,
}

/// How the report of a refused assignment ends (`v: readonly variable`). No
/// other arithmetic message ends like this.
pub(super) const READONLY_REPORT: &str = ": readonly variable";

type ArithResult<T> = std::result::Result<T, String>;

/// One budget for textual expansion, recursive expression evaluation, and
/// every evaluation that starts while another one runs. Atomic only because
/// the interpreter is `Sync`; evaluation is synchronous.
#[derive(Default)]
pub(super) struct ArithmeticBudget {
    depth: AtomicUsize,
    fuel: AtomicUsize,
}

impl ArithmeticBudget {
    /// New fuel, unless an evaluation is running.
    fn refill(&self) {
        if self.depth.load(Relaxed) == 0 {
            self.fuel
                .store(Interpreter::MAX_ARITHMETIC_EXPANSION_FUEL, Relaxed);
        }
    }

    /// Every `enter` that succeeds needs a `leave`.
    pub(super) fn enter(&self) -> ArithResult<()> {
        self.refill();
        if self.depth.load(Relaxed) + 1 >= Interpreter::MAX_ARITHMETIC_DEPTH {
            return Err("expression recursion level exceeded".to_string());
        }
        self.depth.fetch_add(1, Relaxed);
        Ok(())
    }

    pub(super) fn leave(&self) {
        self.depth.fetch_sub(1, Relaxed);
    }

    fn charge(&self, src: &str) -> ArithResult<()> {
        if src.len() > Interpreter::MAX_ARITHMETIC_EXPANSION_BYTES {
            return Err("expression too long".to_string());
        }
        let left = self
            .fuel
            .load(Relaxed)
            .checked_sub(src.len().max(1))
            .ok_or_else(|| "expression recursion level exceeded".to_string())?;
        self.fuel.store(left, Relaxed);
        Ok(())
    }
}

/// Writes are evaluator-local; evaluations share only the budget.
struct ArithEval<'a> {
    interp: &'a Interpreter,
    overlay: HashMap<(String, Option<String>), String>,
    writes: Vec<ArithWrite>,
    noeval: u32,
}

struct ArithParser<'s> {
    src: &'s str,
    toks: Vec<(Tok, usize)>,
    pos: usize,
}

impl ArithParser<'_> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].0
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].0.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }
    fn rest(&self) -> &str {
        &self.src[self.toks[self.pos].1..]
    }
    fn err(&self, msg: &str) -> String {
        let rest = self.rest().trim();
        if rest.is_empty() {
            msg.to_string()
        } else {
            format!("{msg} (error token is \"{}\")", diag_echo(rest))
        }
    }
}

impl<'a> ArithEval<'a> {
    fn new(interp: &'a Interpreter) -> Self {
        interp.arith_budget.refill();
        Self {
            interp,
            overlay: HashMap::new(),
            writes: Vec::new(),
            noeval: 0,
        }
    }

    fn enter(&mut self) -> ArithResult<()> {
        self.interp.arith_budget.enter()
    }

    fn leave(&mut self) {
        self.interp.arith_budget.leave();
    }

    /// Evaluate a full expression (already `$`-expanded). Empty -> 0.
    fn eval_str(&mut self, src: &str) -> ArithResult<i64> {
        self.enter()?;
        let result = self.eval_str_inner(src);
        self.leave();
        result
    }

    fn eval_str_inner(&mut self, src: &str) -> ArithResult<i64> {
        self.interp.arith_budget.charge(src)?;
        if src.trim().is_empty() {
            return Ok(0);
        }
        let toks = tokenize(src).map_err(|(msg, at)| {
            let rest = src[at..].trim();
            format!("{msg} (error token is \"{}\")", diag_echo(rest))
        })?;
        let mut p = ArithParser { src, toks, pos: 0 };
        let v = self.comma(&mut p)?;
        if !matches!(p.peek(), Tok::Eof) {
            return Err(p.err("syntax error in expression"));
        }
        Ok(v)
    }

    /// Guard and charge the original text before expanding any recursive subscript.
    fn eval_with_dollars(&mut self, src: &str) -> ArithResult<i64> {
        if !src.contains('$') && !src.contains('"') {
            return self.eval_str(src);
        }
        self.enter()?;
        let result = (|| {
            self.interp.arith_budget.charge(src)?;
            let expanded = self.expand_arith_dollars(src)?;
            self.eval_str(&expanded)
        })();
        self.leave();
        result
    }

    fn comma(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.assign(p)?;
        while p.is_op(",") {
            p.next();
            v = self.assign(p)?;
        }
        Ok(v)
    }

    fn assign(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        if let Tok::Ident(name, sub) = p.peek().clone()
            && let Tok::Op(op) = p.peek_at(1).clone()
            && matches!(
                op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "&=" | "^=" | "|="
            )
        {
            // THREAT[TM-DOS-026]: Bound right-recursive assignment chains (`a=b=c=...=1`)
            // against MAX_ARITHMETIC_DEPTH so chained assignments cannot overflow the stack.
            self.enter()?;
            p.next();
            p.next();
            let result = (|| {
                let lv = self.lvalue(&name, sub.as_deref())?;
                let rhs_at = p.toks[p.pos].1;
                let rhs = self.assign(p)?;
                let value = if op == "=" {
                    rhs
                } else {
                    let cur = self.read_lvalue_int(&lv)?;
                    self.binop(&op[..op.len() - 1], cur, rhs, rhs_at, p)?
                };
                self.store(&lv, value);
                Ok(value)
            })();
            self.leave();
            return result;
        }
        let v = self.cond(p)?;
        if let Tok::Op(op) = p.peek()
            && matches!(
                *op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "&=" | "^=" | "|="
            )
        {
            return Err(p.err("attempted assignment to non-variable"));
        }
        Ok(v)
    }

    fn cond(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let c = self.lor(p)?;
        if !p.is_op("?") {
            return Ok(c);
        }
        // THREAT[TM-DOS-026]: Bound nested/chained ternary expressions (`1?1:1?1:...`)
        // against MAX_ARITHMETIC_DEPTH to prevent native stack overflow.
        self.enter()?;
        p.next();
        let result = (|| {
            if c == 0 {
                self.noeval += 1;
            }
            let t = self.comma(p);
            if c == 0 {
                self.noeval -= 1;
            }
            let t = t?;
            if !p.is_op(":") {
                return Err(p.err("`:' expected for conditional expression"));
            }
            p.next();
            if c != 0 {
                self.noeval += 1;
            }
            let f = self.cond(p);
            if c != 0 {
                self.noeval -= 1;
            }
            let f = f?;
            Ok(if c != 0 { t } else { f })
        })();
        self.leave();
        result
    }

    fn lor(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.land(p)?;
        while p.is_op("||") {
            p.next();
            let skip = v != 0;
            if skip {
                self.noeval += 1;
            }
            let r = self.land(p);
            if skip {
                self.noeval -= 1;
            }
            let r = r?;
            v = i64::from(v != 0 || r != 0);
        }
        Ok(v)
    }

    fn land(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.bor(p)?;
        while p.is_op("&&") {
            p.next();
            let skip = v == 0;
            if skip {
                self.noeval += 1;
            }
            let r = self.bor(p);
            if skip {
                self.noeval -= 1;
            }
            let r = r?;
            v = i64::from(v != 0 && r != 0);
        }
        Ok(v)
    }

    fn bor(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.bxor(p)?;
        while p.is_op("|") {
            p.next();
            v |= self.bxor(p)?;
        }
        Ok(v)
    }

    fn bxor(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.band(p)?;
        while p.is_op("^") {
            p.next();
            v ^= self.band(p)?;
        }
        Ok(v)
    }

    fn band(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.equality(p)?;
        while p.is_op("&") {
            p.next();
            v &= self.equality(p)?;
        }
        Ok(v)
    }

    fn equality(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.relational(p)?;
        loop {
            let op = match p.peek() {
                Tok::Op(o @ ("==" | "!=")) => *o,
                _ => return Ok(v),
            };
            p.next();
            let r = self.relational(p)?;
            v = i64::from(if op == "==" { v == r } else { v != r });
        }
    }

    fn relational(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.shift(p)?;
        loop {
            let op = match p.peek() {
                Tok::Op(o @ ("<" | ">" | "<=" | ">=")) => *o,
                _ => return Ok(v),
            };
            p.next();
            let r = self.shift(p)?;
            v = i64::from(match op {
                "<" => v < r,
                ">" => v > r,
                "<=" => v <= r,
                _ => v >= r,
            });
        }
    }

    fn shift(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.additive(p)?;
        loop {
            let op = match p.peek() {
                Tok::Op(o @ ("<<" | ">>")) => *o,
                _ => return Ok(v),
            };
            p.next();
            let rhs_at = p.toks[p.pos].1;
            let r = self.additive(p)?;
            v = self.binop(op, v, r, rhs_at, p)?;
        }
    }

    fn additive(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.multiplicative(p)?;
        loop {
            let op = match p.peek() {
                Tok::Op(o @ ("+" | "-")) => *o,
                // `5--1` / `5++1`: binary operator followed by a unary one.
                Tok::Op("--") => {
                    p.toks[p.pos].0 = Tok::Op("-");
                    let at = p.toks[p.pos].1 + 1;
                    p.toks.insert(p.pos + 1, (Tok::Op("-"), at));
                    "-"
                }
                Tok::Op("++") => {
                    p.toks[p.pos].0 = Tok::Op("+");
                    let at = p.toks[p.pos].1 + 1;
                    p.toks.insert(p.pos + 1, (Tok::Op("+"), at));
                    "+"
                }
                _ => return Ok(v),
            };
            p.next();
            let r = self.multiplicative(p)?;
            v = if op == "+" {
                v.wrapping_add(r)
            } else {
                v.wrapping_sub(r)
            };
        }
    }

    fn multiplicative(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let mut v = self.power(p)?;
        loop {
            let op = match p.peek() {
                Tok::Op(o @ ("*" | "/" | "%")) => *o,
                _ => return Ok(v),
            };
            p.next();
            let rhs_at = p.toks[p.pos].1;
            let r = self.power(p)?;
            v = self.binop(op, v, r, rhs_at, p)?;
        }
    }

    fn power(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let base = self.unary(p)?;
        if p.is_op("**") {
            p.next();
            let rhs_at = p.toks[p.pos].1;
            self.enter()?;
            let exp = self.power(p);
            self.leave();
            return self.binop("**", base, exp?, rhs_at, p);
        }
        Ok(base)
    }

    fn unary(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        let op = match p.peek() {
            Tok::Op(o @ ("!" | "~" | "-" | "+")) => Some(*o),
            Tok::Op(o @ ("++" | "--")) => {
                if let Tok::Ident(name, sub) = p.peek_at(1).clone() {
                    let inc = *o == "++";
                    p.next();
                    p.next();
                    let lv = self.lvalue(&name, sub.as_deref())?;
                    let cur = self.read_lvalue_int(&lv)?;
                    let v = if inc {
                        cur.wrapping_add(1)
                    } else {
                        cur.wrapping_sub(1)
                    };
                    self.store(&lv, v);
                    return Ok(v);
                }
                // `++5` / `--5`: two unary signs.
                let single = if *o == "++" { "+" } else { "-" };
                p.toks[p.pos].0 = Tok::Op(single);
                let at = p.toks[p.pos].1 + 1;
                p.toks.insert(p.pos + 1, (Tok::Op(single), at));
                Some(single)
            }
            _ => None,
        };
        let Some(op) = op else {
            return self.primary(p);
        };
        p.next();
        self.enter()?;
        let v = self.unary(p);
        self.leave();
        let v = v?;
        Ok(match op {
            "!" => i64::from(v == 0),
            "~" => !v,
            "-" => v.wrapping_neg(),
            _ => v,
        })
    }

    fn primary(&mut self, p: &mut ArithParser) -> ArithResult<i64> {
        match p.peek().clone() {
            Tok::LParen => {
                p.next();
                self.enter()?;
                let v = self.comma(p);
                self.leave();
                let v = v?;
                if !matches!(p.peek(), Tok::RParen) {
                    return Err(p.err("missing `)'"));
                }
                p.next();
                Ok(v)
            }
            Tok::Num(s) => {
                let v = parse_arith_number(&s)
                    .map_err(|m| format!("{m} (error token is \"{}\")", diag_echo(&s)))?;
                p.next();
                Ok(v)
            }
            Tok::Ident(name, sub) => {
                p.next();
                // `a[]` reads as 0 (bash reports "bad array subscript" but
                // keeps evaluating).
                if sub.as_deref().is_some_and(|s| s.trim().is_empty())
                    && !matches!(p.peek(), Tok::Op("++" | "--"))
                {
                    return Ok(0);
                }
                // A plain read of `a[-9]` past the start reports and reads 0
                // (bash); `a[-9]++` stays an error.
                let soft = !matches!(p.peek(), Tok::Op("++" | "--"));
                let Some(lv) = self.lvalue_mode(&name, sub.as_deref(), soft)? else {
                    return Ok(0);
                };
                let cur = self.read_lvalue_int(&lv)?;
                match p.peek() {
                    Tok::Op(o @ ("++" | "--")) => {
                        let inc = *o == "++";
                        p.next();
                        let v = if inc {
                            cur.wrapping_add(1)
                        } else {
                            cur.wrapping_sub(1)
                        };
                        self.store(&lv, v);
                        Ok(cur)
                    }
                    _ => Ok(cur),
                }
            }
            _ => Err(p.err("syntax error: operand expected")),
        }
    }

    /// `rhs_at` is where the right operand starts: bash names it as the error
    /// token of a division by 0.
    fn binop(
        &mut self,
        op: &str,
        l: i64,
        r: i64,
        rhs_at: usize,
        p: &ArithParser,
    ) -> ArithResult<i64> {
        Ok(match op {
            "+" => l.wrapping_add(r),
            "-" => l.wrapping_sub(r),
            "*" => l.wrapping_mul(r),
            "/" | "%" => {
                if r == 0 {
                    if self.noeval > 0 {
                        return Ok(0);
                    }
                    let token = p.src.get(rhs_at..).unwrap_or("").trim();
                    return Err(format!(
                        "division by 0 (error token is \"{}\")",
                        diag_echo(token)
                    ));
                }
                if op == "/" {
                    l.wrapping_div(r)
                } else {
                    l.wrapping_rem(r)
                }
            }
            "**" => {
                if r < 0 {
                    if self.noeval > 0 {
                        return Ok(0);
                    }
                    return Err("exponent less than 0".to_string());
                }
                wrapping_ipow(l, r)
            }
            "<<" => l.wrapping_shl((r & 63) as u32),
            ">>" => l.wrapping_shr((r & 63) as u32),
            "&" => l & r,
            "|" => l | r,
            "^" => l ^ r,
            _ => r,
        })
    }

    /// Resolve `name` / `name[sub]` to a concrete storage slot.
    fn lvalue(&mut self, name: &str, sub: Option<&str>) -> ArithResult<LValue> {
        self.lvalue_mode(name, sub, false).map(|lv| {
            lv.unwrap_or_else(|| LValue {
                name: String::new(),
                key: None,
            })
        })
    }

    /// [`Self::lvalue`]; with `soft_oob` a negative index before element 0
    /// is reported as a warning and gives `None` instead of an error.
    fn lvalue_mode(
        &mut self,
        name: &str,
        sub: Option<&str>,
        soft_oob: bool,
    ) -> ArithResult<Option<LValue>> {
        let resolved = self.interp.resolve_nameref(name).to_string();
        let (name, sub): (String, Option<String>) = match sub {
            Some(s) => (resolved, Some(s.to_string())),
            None => match parse_embedded_array_ref(&resolved) {
                Some((n, s)) => (n.to_string(), Some(s.to_string())),
                None => (resolved, None),
            },
        };
        let Some(sub) = sub else {
            return Ok(Some(LValue { name, key: None }));
        };
        if self.interp.is_assoc_array(&name) {
            let key = if sub.contains('\\') {
                Interpreter::unescape_pattern_literal(&sub)
            } else {
                strip_subscript_quotes(&sub).to_string()
            };
            return Ok(Some(LValue {
                name,
                key: Some(key),
            }));
        }
        if sub.trim().is_empty() {
            return Err(format!("{name}[]: bad array subscript"));
        }
        let mut idx = self.eval_str(&sub)?;
        if idx < 0 {
            let len = self.interp.indexed_len_for_subscript(&name);
            idx += len;
            if idx < 0 && self.noeval == 0 {
                if soft_oob {
                    self.interp.warn_bad_subscript(&name);
                    return Ok(None);
                }
                // `set -e` ends the shell there, as for `a[-5]=1`.
                self.interp.bad_subscript(&format!("{name}[{sub}]"));
                return Err(format!("{name}[{sub}]: bad array subscript"));
            }
        }
        Ok(Some(LValue {
            name,
            key: Some(idx.max(0).to_string()),
        }))
    }

    fn read_lvalue_str(&self, lv: &LValue) -> String {
        if let Some(v) = self.overlay.get(&(lv.name.clone(), lv.key.clone())) {
            return v.clone();
        }
        let interp = self.interp;
        match &lv.key {
            None => interp.expand_variable(&lv.name),
            Some(key) => {
                if let Some(arr) = interp.scoped.assoc_arrays.get(&lv.name) {
                    return arr.get(key).cloned().unwrap_or_default();
                }
                let idx: usize = key.parse().unwrap_or(0);
                if let Some(arr) = interp.scoped.arrays.get(&lv.name) {
                    return arr.get(&idx).cloned().unwrap_or_default();
                }
                if idx == 0 {
                    interp.expand_variable(&lv.name)
                } else {
                    String::new()
                }
            }
        }
    }

    fn read_lvalue_int(&mut self, lv: &LValue) -> ArithResult<i64> {
        if self.noeval == 0
            && self.interp.is_nounset_for_arith()
            && !self.overlay.keys().any(|(n, _)| *n == lv.name)
            && self.interp.arith_name_unbound(&lv.name)
        {
            self.interp.record_arith_unbound(&lv.name);
            return Err(format!("{}: unbound variable", lv.name));
        }
        let s = self.read_lvalue_str(lv);
        let t = s.trim();
        if t.is_empty() {
            return Ok(0);
        }
        if let Ok(v) = t.parse::<i64>() {
            return Ok(v);
        }
        if self.noeval > 0 {
            return Ok(0);
        }
        self.enter()?;
        let r = self.eval_str(t);
        self.leave();
        r
    }

    fn store(&mut self, lv: &LValue, value: i64) {
        if self.noeval > 0 {
            return;
        }
        let v = value.to_string();
        self.overlay
            .insert((lv.name.clone(), lv.key.clone()), v.clone());
        self.writes.push((lv.name.clone(), lv.key.clone(), v));
    }
}

impl Interpreter {
    /// True when `name` is (or is declared as) an associative array.
    pub(super) fn is_assoc_array(&self, name: &str) -> bool {
        self.scoped.assoc_arrays.contains_key(name)
    }

    /// Element count used to resolve negative subscripts: max index + 1 for
    /// arrays, 1 for a set scalar (element 0), 0 otherwise.
    pub(super) fn indexed_len_for_subscript(&self, name: &str) -> i64 {
        if let Some(arr) = self.scoped.arrays.get(name) {
            return arr.next_index() as i64;
        }
        i64::from(self.lookup_regular_variable(name).is_some())
    }

    /// Evaluate `expr`, returning the value or an error message, plus the
    /// assignments made (in order, including those before an error).
    pub(super) fn arith_eval(&self, expr: &str) -> (ArithResult<i64>, Vec<ArithWrite>) {
        let mut ev = ArithEval::new(self);
        let r = ev.eval_with_dollars(expr);
        (r, ev.writes)
    }

    /// Conditional operands have already undergone shell expansion.
    pub(super) fn arith_eval_unexpanded(&self, expr: &str) -> (ArithResult<i64>, Vec<ArithWrite>) {
        let mut ev = ArithEval::new(self);
        let result = ev.eval_str(expr);
        (result, ev.writes)
    }

    /// Apply writes produced by [`arith_eval`](Self::arith_eval).
    ///
    /// THREAT[TM-INJ-019]: a readonly variable or array refuses its write, and
    /// the expression ends there.
    pub(super) fn apply_arith_writes(&mut self, writes: Vec<ArithWrite>) -> ArithResult<()> {
        for (name, key, value) in writes {
            if let Some(name) = self.readonly_target(&name) {
                return Err(self.refuse_readonly(&name));
            }
            match key {
                None => self.set_variable(name, value),
                Some(key) => {
                    if self.scoped.assoc_arrays.contains_key(&name) {
                        self.set_assoc_element_checked(name, key, value);
                    } else {
                        self.set_parameter_expansion_target(&format!("{name}[{key}]"), value);
                    }
                }
            }
        }
        Ok(())
    }

    /// Evaluate with side effects; errors are returned to the caller.
    pub(super) fn try_evaluate_arithmetic_with_assign(&mut self, expr: &str) -> ArithResult<i64> {
        let (r, writes) = self.arith_eval(expr);
        self.apply_arith_writes(writes)?;
        r.map_err(|m| format!("{}: {m}", diag_echo(expr.trim())))
    }

    /// Evaluate with side effects; an error is recorded for the command
    /// boundary (line abort) and the value reads as 0.
    pub(super) fn evaluate_arithmetic_with_assign(&mut self, expr: &str) -> i64 {
        match self.try_evaluate_arithmetic_with_assign(expr) {
            Ok(v) => v,
            Err(msg) => {
                self.record_arith_error(msg);
                0
            }
        }
    }

    /// Evaluate without side effects; an error is recorded for the command
    /// boundary (line abort) and the value reads as 0.
    pub(super) fn evaluate_arithmetic(&self, expr: &str) -> i64 {
        let (result, writes) = self.arith_eval(expr);
        if let Some(name) = writes.iter().find_map(|w| self.readonly_target(&w.0)) {
            self.record_arith_error(self.refuse_readonly(&name));
            return 0;
        }
        match result {
            Ok(v) => v,
            Err(msg) => {
                self.record_arith_error(format!("{}: {msg}", diag_echo(expr.trim())));
                0
            }
        }
    }

    pub(super) fn record_arith_error(&self, msg: String) {
        if let Ok(mut slot) = self.arith_error.lock()
            && slot.is_none()
        {
            *slot = Some(msg);
        }
    }

    /// bash's arithmetic diagnostic: `bash: line N: <prefix><expr>: <what>`.
    /// `prefix` names the reporting builtin (`((: `, `let: `), empty for an
    /// expansion. A refused write is reported by the variable, not by the
    /// expression: without prefix.
    pub(super) fn arith_diag(&self, prefix: &str, msg: &str) -> String {
        let prefix = if msg.ends_with(READONLY_REPORT) {
            ""
        } else {
            prefix
        };
        self.diag(format!("{prefix}{msg}\n"))
    }

    pub(super) fn is_nounset_for_arith(&self) -> bool {
        self.is_nounset()
    }

    /// `set -u`: a name with no value at all (an indexed array with
    /// elements is set even where the subscript is not; an empty
    /// associative array is not).
    pub(super) fn arith_name_unbound(&self, name: &str) -> bool {
        !self.is_variable_set(name)
            && self.scoped.arrays.get(name).is_none_or(|a| a.is_empty())
            && self
                .scoped
                .assoc_arrays
                .get(name)
                .is_none_or(|a| a.is_empty())
    }

    pub(super) fn record_arith_unbound(&self, name: &str) {
        if let Ok(mut slot) = self.arith_unbound.lock()
            && slot.is_none()
        {
            *slot = Some(self.unbound_variable_diag(name));
        }
    }

    pub(super) fn has_arith_unbound(&self) -> bool {
        self.arith_unbound.lock().is_ok_and(|s| s.is_some())
    }

    pub(super) fn take_arith_unbound(&self) -> Option<String> {
        self.arith_unbound.lock().ok().and_then(|mut s| s.take())
    }

    pub(super) fn take_arith_error(&self) -> Option<String> {
        self.arith_error.lock().ok().and_then(|mut s| s.take())
    }

    /// Read-only parameter/redirect lookup uses the same guarded expansion path.
    pub(super) fn expand_name_or_array_element(&self, name: &str) -> String {
        let mut ev = ArithEval::new(self);
        match ev.expand_name_or_array_element(name) {
            Ok(value) => value.into_inner(),
            Err(msg) => {
                self.record_arith_error(msg);
                String::new()
            }
        }
    }
}

impl ArithEval<'_> {
    fn new_text(&self) -> ArithResult<BudgetedString> {
        BudgetedString::new(Some(&self.interp.execution_budget)).map_err(|e| e.to_string())
    }

    // THREAT[TM-DOS-026]: admit expanded bytes before allocation, even when
    // the final array writer would reject them. The shared checkpoint is
    // synchronous so the async timeout need not preempt this scanner.
    fn append_text(interp: &Interpreter, out: &mut BudgetedString, text: &str) -> ArithResult<()> {
        if out.len().saturating_add(text.len()) > Interpreter::MAX_ARITHMETIC_EXPANSION_BYTES {
            return Err("expression too long".to_string());
        }
        interp
            .execution_budget
            .consume_work(text.len().max(1) as u64)
            .map_err(|e| e.to_string())?;
        out.try_push_str(text).map_err(|e| e.to_string())
    }

    fn copy_text(&self, text: &str) -> ArithResult<BudgetedString> {
        let mut out = self.new_text()?;
        self.interp
            .execution_budget
            .consume_work(text.len().max(1) as u64)
            .map_err(|e| e.to_string())?;
        out.try_push_str(text).map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn join_array(&self, name: &str, separator: &str) -> ArithResult<BudgetedString> {
        let name = self.interp.resolve_nameref(name);
        let mut out = self.new_text()?;
        let mut first = true;
        let mut append = |value: &str| {
            if !first {
                Self::append_text(self.interp, &mut out, separator)?;
            }
            first = false;
            Self::append_text(self.interp, &mut out, value)
        };
        if let Some(arr) = self.interp.scoped.assoc_arrays.get(name) {
            // Admit the ordering vector and stable sort's scratch storage.
            let _lease = self
                .interp
                .execution_budget
                .lease_bytes(
                    arr.len()
                        .saturating_mul(std::mem::size_of::<&String>())
                        .saturating_mul(2),
                )
                .map_err(|e| e.to_string())?;
            for key in super::declare::assoc_keys_bash_order(arr) {
                append(&arr[key])?;
            }
        } else if let Some(arr) = self.interp.scoped.arrays.get(name) {
            let _lease = self
                .interp
                .execution_budget
                .lease_bytes(
                    arr.len()
                        .saturating_mul(std::mem::size_of::<(&usize, &String)>()),
                )
                .map_err(|e| e.to_string())?;
            let mut items: Vec<_> = arr.iter().collect();
            items.sort_unstable_by_key(|(i, _)| **i);
            for (_, value) in items {
                append(value)?;
            }
        } else if let Some(value) = self.interp.lookup_regular_variable_ref(name) {
            append(value)?;
        }
        Ok(out)
    }

    fn expand_variable(&mut self, name: &str) -> ArithResult<BudgetedString> {
        self.enter()?;
        let result = {
            let resolved = self.interp.resolve_nameref(name);
            if parse_embedded_array_ref(resolved).is_some() {
                self.expand_name_or_array_element(resolved)
            } else if self.interp.is_nounset_for_arith() && !self.interp.is_variable_set(resolved) {
                self.interp.record_arith_unbound(resolved);
                Err(format!("{resolved}: unbound variable"))
            } else {
                self.copy_text(&self.interp.expand_variable_cow(resolved))
            }
        };
        self.leave();
        result
    }

    fn expand_variable_or_literal(&mut self, sub: &str) -> ArithResult<BudgetedString> {
        self.interp.arith_budget.charge(sub)?;
        self.interp
            .execution_budget
            .consume_work(sub.len().max(1) as u64)
            .map_err(|e| e.to_string())?;
        let trimmed = sub.trim();
        if !trimmed.contains(['"', '\'', '\\'])
            && trimmed.matches('$').count() <= 1
            && let Some(name) = trimmed.strip_prefix('$')
        {
            let key = self.expand_variable(name.trim_start_matches('{').trim_end_matches('}'))?;
            if key.len() > Interpreter::MAX_ARITHMETIC_EXPANSION_BYTES {
                return Err("expression too long".to_string());
            }
            return Ok(key);
        }
        if !sub.contains(['$', '"', '\'', '\\']) {
            return self.copy_text(sub);
        }
        let mut result = self.new_text()?;
        let interp = self.interp;
        Interpreter::scan_key_text(
            sub,
            |name, braced| {
                if braced {
                    if let Some(array) = name
                        .strip_suffix("[@]")
                        .or_else(|| name.strip_suffix("[*]"))
                    {
                        let separator = if name.ends_with("[*]") {
                            self.interp.get_ifs_separator()
                        } else {
                            " ".to_string()
                        };
                        return self.join_array(array, &separator);
                    }
                    self.expand_brace_expr_in_arithmetic(name)
                } else {
                    self.expand_variable(name)
                }
            },
            |text| Self::append_text(interp, &mut result, text),
        )?;
        Ok(result)
    }

    /// Textual `$` expansion inside an arithmetic expression (`$x`, `${..}`,
    /// `$1`, `$#`, ...). Bare identifiers are left for the evaluator.
    /// Double quotes are dropped (`"$x"` is `$x`).
    fn expand_arith_dollars(&mut self, expr: &str) -> ArithResult<BudgetedString> {
        if !expr.contains('$') && !expr.contains('"') {
            return self.copy_text(expr);
        }
        let expr = &*crate::parser::dollar_brackets_to_parens(expr);
        let mut unquoted = self.new_text()?;
        for ch in expr.chars().filter(|ch| *ch != '"') {
            Self::append_text(self.interp, &mut unquoted, ch.encode_utf8(&mut [0; 4]))?;
        }
        let expr = unquoted;
        let mut result = self.new_text()?;
        let mut chars = expr.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '$' {
                Self::append_text(self.interp, &mut result, ch.encode_utf8(&mut [0; 4]))?;
                continue;
            }
            if chars.peek() == Some(&'(') && chars.clone().nth(1) == Some('(') {
                // `$((...))` inside arithmetic (`a[$((i/3))]=x`,
                // `$((1 + $((2)) ))`): its value, evaluated here.
                chars.next();
                chars.next();
                let mut inner = self.new_text()?;
                let mut depth = 0i32;
                while let Some(c) = chars.next() {
                    match c {
                        '(' => depth += 1,
                        ')' if depth == 0 && chars.peek() == Some(&')') => {
                            chars.next();
                            break;
                        }
                        ')' => depth -= 1,
                        _ => {}
                    }
                    Self::append_text(self.interp, &mut inner, c.encode_utf8(&mut [0; 4]))?;
                }
                // THREAT[TM-DOS-130]: nesting recurses; bash-like scripts need few levels.
                if inner.matches("$((").count() > 32 {
                    return Err("expression recursion level exceeded".to_string());
                } else {
                    let value = ArithEval::new(self.interp).eval_with_dollars(&inner)?;
                    Self::append_text(self.interp, &mut result, &value.to_string())?;
                }
            } else if chars.peek() == Some(&'{') {
                chars.next();
                let mut brace_content = self.new_text()?;
                let mut brace_depth = 1i32;
                for c in chars.by_ref() {
                    if c == '{' {
                        brace_depth += 1;
                    } else if c == '}' {
                        brace_depth -= 1;
                        if brace_depth == 0 {
                            break;
                        }
                    }
                    Self::append_text(self.interp, &mut brace_content, c.encode_utf8(&mut [0; 4]))?;
                }
                Self::append_text(
                    self.interp,
                    &mut result,
                    &self.expand_brace_expr_in_arithmetic(&brace_content)?,
                )?;
            } else if let Some(&c) = chars.peek()
                && matches!(c, '#' | '?' | '$' | '!' | '@' | '*' | '-' | '0'..='9')
            {
                chars.next();
                Self::append_text(
                    self.interp,
                    &mut result,
                    &self.expand_variable(&c.to_string())?,
                )?;
            } else {
                let mut name = self.new_text()?;
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        Self::append_text(self.interp, &mut name, c.encode_utf8(&mut [0; 4]))?;
                        chars.next();
                    } else {
                        break;
                    }
                }
                if name.is_empty() {
                    Self::append_text(self.interp, &mut result, "$")?;
                } else {
                    Self::append_text(self.interp, &mut result, &self.expand_variable(&name)?)?;
                }
            }
        }
        Ok(result)
    }

    /// Expand a `${...}` expression encountered inside arithmetic context.
    /// Handles: `${#arr[@]}`, `${#arr[*]}`, `${#var}`, `${arr[idx]}`, `${var}`.
    fn expand_brace_expr_in_arithmetic(&mut self, inner: &str) -> ArithResult<BudgetedString> {
        // ${#arr[@]} or ${#arr[*]} — array length
        if let Some(rest) = inner.strip_prefix('#') {
            if let Some(bracket) = rest.find('[') {
                if !rest.ends_with(']') {
                    return self.copy_text("0");
                }
                let end = rest.len() - 1;
                if bracket + 1 > end {
                    return self.copy_text("0");
                }
                let arr_name = &rest[..bracket];
                let idx = &rest[bracket + 1..end];
                if idx == "@" || idx == "*" {
                    if let Some(arr) = self.interp.scoped.arrays.get(arr_name) {
                        return self.copy_text(&arr.len().to_string());
                    }
                    if let Some(arr) = self.interp.scoped.assoc_arrays.get(arr_name) {
                        return self.copy_text(&arr.len().to_string());
                    }
                    return self.copy_text("0");
                }
                let val = self.expand_name_or_array_element(&rest[..=end])?;
                return self.copy_text(&self.interp.shell_length(&val).to_string());
            }
            let val = self.expand_variable(rest)?;
            return self.copy_text(&self.interp.shell_length(&val).to_string());
        }

        if let Some(bracket) = inner.find('[')
            && inner.ends_with(']')
            && is_valid_var_name(&inner[..bracket])
        {
            return self.expand_name_or_array_element(inner);
        }

        let has_operator = inner.contains("%%")
            || inner.contains('%')
            || (inner.contains('#') && !inner.starts_with('#'))
            || inner.contains(":-");
        if has_operator {
            return self.expand_param_op_in_arithmetic(inner);
        }

        self.expand_variable(inner)
    }

    /// Expand a parameter expansion with operators inside arithmetic context.
    /// Handles common cases like ${var%%-*}, ${var##prefix}, etc.
    fn expand_param_op_in_arithmetic(&mut self, inner: &str) -> ArithResult<BudgetedString> {
        for (pos, ch) in inner.char_indices() {
            match ch {
                '%' => {
                    let name = &inner[..pos];
                    let value = self.expand_name_or_array_element(name)?;
                    if inner[pos..].starts_with("%%") {
                        let pattern = &inner[pos + 2..];
                        return self
                            .copy_text(&self.interp.remove_pattern(&value, pattern, false, true));
                    }
                    let pattern = &inner[pos + 1..];
                    return self
                        .copy_text(&self.interp.remove_pattern(&value, pattern, false, false));
                }
                '#' if pos > 0 => {
                    let name = &inner[..pos];
                    let value = self.expand_name_or_array_element(name)?;
                    if inner[pos..].starts_with("##") {
                        let pattern = &inner[pos + 2..];
                        return self
                            .copy_text(&self.interp.remove_pattern(&value, pattern, true, true));
                    }
                    let pattern = &inner[pos + 1..];
                    return self
                        .copy_text(&self.interp.remove_pattern(&value, pattern, true, false));
                }
                ':' if inner[pos..].starts_with(":-") => {
                    let name = &inner[..pos];
                    let default = &inner[pos + 2..];
                    if !name.contains('[') && !self.interp.is_variable_set(name) {
                        return self.copy_text(default);
                    }
                    let value = self.expand_name_or_array_element(name)?;
                    if value.is_empty() {
                        return self.copy_text(default);
                    }
                    return Ok(value);
                }
                _ => {}
            }
        }
        self.expand_name_or_array_element(inner)
    }

    /// Resolve `name` or `arr[idx]` to its current string value.
    /// Used by parameter expansion inside arithmetic so `${arr[$key]:-N}` and
    /// friends can read associative/indexed array elements — `expand_variable`
    /// alone only handles scalar names. Fixes issue #1776.
    fn expand_name_or_array_element(&mut self, name: &str) -> ArithResult<BudgetedString> {
        if let Some(bracket) = name.find('[')
            && name.ends_with(']')
        {
            let arr_name = &name[..bracket];
            let resolved = self.interp.resolve_nameref(arr_name);
            let idx_str = strip_subscript_quotes(&name[bracket + 1..name.len() - 1]);
            if let Some(arr) = self.interp.scoped.assoc_arrays.get(resolved) {
                let key = self.expand_variable_or_literal(idx_str)?;
                return self.copy_text(arr.get(&*key).map_or("", String::as_str));
            }
            if let Some(arr) = self.interp.scoped.arrays.get(resolved) {
                let idx = self.resolve_indexed_array_subscript(resolved, idx_str)?;
                return self.copy_text(arr.get(&idx).map_or("", String::as_str));
            }
            if self.resolve_indexed_array_subscript(resolved, idx_str)? == 0 {
                return self.expand_variable(resolved);
            }
            return self.new_text();
        }
        self.expand_variable(name)
    }
    fn resolve_indexed_array_subscript(&mut self, name: &str, sub: &str) -> ArithResult<usize> {
        // Preserve read-only dollar-subscript behavior: discard child writes,
        // but never refresh depth or fuel on a recursive entry.
        let raw = ArithEval::new(self.interp).eval_with_dollars(sub)?;
        Ok(self.interp.normalize_indexed_array_subscript(name, raw))
    }
}

/// Drop one layer of matching quotes around a subscript: `c["x y"]` -> key `x y`.
fn strip_subscript_quotes(sub: &str) -> &str {
    let t = sub.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        sub
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_bash_bases() {
        assert_eq!(parse_arith_number("0x1f"), Ok(31));
        assert_eq!(parse_arith_number("017"), Ok(15));
        assert_eq!(parse_arith_number("2#101"), Ok(5));
        assert_eq!(parse_arith_number("64#@"), Ok(62));
        assert_eq!(parse_arith_number("36#Z"), Ok(35));
        assert!(parse_arith_number("08").is_err());
        assert!(parse_arith_number("65#1").is_err());
        assert_eq!(
            parse_arith_number("99999999999999999999"),
            Ok(7766279631452241919)
        );
    }

    #[test]
    fn tokenizer_rejects_unknown_operator() {
        assert!(tokenize("1 $ 2").is_err());
        assert!(tokenize("a[1 ").is_err());
        assert_eq!(tokenize("a[b[1]]+1").unwrap().len(), 4);
    }
    #[test]
    fn arithmetic_text_cap_and_cancellation_precede_growth() {
        let mut interp = Interpreter::new(Arc::new(crate::InMemoryFs::new()));
        interp.begin_execution_budget();
        let ev = ArithEval::new(&interp);
        let mut out = ev.new_text().unwrap();
        let prefix = "é".repeat(32_768);
        ArithEval::append_text(&interp, &mut out, &prefix).unwrap();
        assert_eq!(out.len(), 65_536);
        assert_eq!(
            ArithEval::append_text(&interp, &mut out, "x"),
            Err("expression too long".to_string())
        );
        assert_eq!(&*out, prefix);
        let mut cancelled = ev.new_text().unwrap();
        interp
            .cancellation_token()
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(ArithEval::append_text(&interp, &mut cancelled, "x").is_err());
        assert!(cancelled.is_empty());
    }
}
