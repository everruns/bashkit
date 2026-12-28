//! bc builtin - arbitrary-precision calculator
//!
//! Supports ibase and obase (2 through 16), scale, basic arithmetic (+, -, *, /, %, ^), comparisons,
//! `sqrt`, `length`, `scale` and the -l math library functions (s, c, a, l, e).
//!
//! Decision (#3190): numbers are exact decimals that carry their own scale,
//! as in GNU bc, and never floats. `scale` bounds only the operations POSIX
//! names, and digits past a result's scale are cut off, not rounded.
//! `bigdecimal` is linked for `printf` anyway; only its `BigInt` is used,
//! because its own division and scale rules differ from bc's.

use async_trait::async_trait;
use bigdecimal::num_bigint::{BigInt, Sign};
use std::cmp::Ordering;

use super::limits::{
    BC_MAX_DIGITS, BC_MAX_NESTING, BC_MAX_OUTPUT_BYTES, BC_MAX_SCALE, BC_MAX_VARIABLE_BYTES,
    cap_exceeded,
};
use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::limits::ExecutionBudget;

/// The bc builtin - arbitrary-precision calculator.
///
/// Usage: echo "expression" | bc [-l]
///
/// Supports:
///   - scale=N for decimal precision
///   - +, -, *, /, %, ^ operators
///   - Comparison: ==, !=, <, >, <=, >=
///   - sqrt(x), length(x), scale(x)
///   - -l flag: math library (s, c, a, l, e)
///   - Multiple expressions separated by newlines or semicolons
pub struct Bc;

#[async_trait]
impl Builtin for Bc {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: bc [OPTION]... [FILE]...\nArbitrary-precision calculator.\n\n  -l\tuse the predefined math library (scale=20, s, c, a, l, e, sqrt)\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("bc (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut math_lib = false;
        let mut operands: Vec<&str> = Vec::new();
        let mut options = true;
        for arg in ctx.args {
            match arg.as_str() {
                "--" if options => options = false,
                "-l" | "--mathlib" if options => math_lib = true,
                // Nothing to silence, warn about or prompt for here.
                "-q" | "--quiet" | "-s" | "--standard" | "-w" | "--warn" | "-i"
                | "--interactive"
                    if options => {}
                _ => operands.push(arg),
            }
        }

        // GNU runs each FILE in order, then standard input.
        let mut sources: Vec<(&str, String)> = Vec::new();
        let mut unavailable = None;
        for &name in &operands {
            match ctx.fs.read_file(&super::resolve_path(ctx.cwd, name)).await {
                Ok(bytes) => {
                    ctx.consume_budget_input(bytes.len())?;
                    sources.push((name, String::from_utf8_lossy(&bytes).into_owned()));
                }
                // Some agents pass the expression itself (`bc "1+2"`).
                Err(_)
                    if sources.is_empty()
                        && ctx.stdin.is_none()
                        && ctx.stdin_stream().is_none()
                        && is_expression(name) =>
                {
                    sources.push((STDIN_NAME, operands.join(" ")));
                    break;
                }
                Err(e) => {
                    let reason = crate::error::io_error_reason(&e);
                    unavailable = Some(if reason == "Is a directory" {
                        format!("bc: {name}: {reason}\n")
                    } else {
                        format!("File {name} is unavailable.\n")
                    });
                    break;
                }
            }
        }
        if unavailable.is_none()
            && ctx.stdin_stream().is_none()
            && let Some(stdin) = ctx.stdin
        {
            sources.push((STDIN_NAME, stdin.to_string()));
        }

        let default_scale = if math_lib { 20 } else { 0 };
        let budget = ctx
            .execution_budget()
            .map(|budget| {
                budget
                    .try_with(Clone::clone)
                    .map_err(|_| crate::Error::Cancelled)
            })
            .transpose()?;
        let mut run = Run {
            state: BcState::new(default_scale, budget),
            line_length: output_line_length(ctx.env.get("BC_LINE_LENGTH")),
            output: String::new(),
            printed: 0,
            stderr: String::new(),
            exit_code: 0,
        };
        let mut flow = Flow::Next;
        for (name, input) in &sources {
            for (index, line) in input.lines().enumerate() {
                flow = run.line(name, index + 1, line)?;
                if !matches!(flow, Flow::Next) {
                    break;
                }
            }
            if !matches!(flow, Flow::Next) {
                break;
            }
        }
        // A stdin that is still arriving: each line is answered at once.
        if matches!(flow, Flow::Next)
            && unavailable.is_none()
            && let Some(mut lines) = super::byte_text::LiveLines::new(&ctx, b'\n')?
        {
            let out = ctx.stdout_stream();
            let mut number = 0;
            loop {
                if let Some(out) = &out
                    && !run.output.is_empty()
                {
                    run.printed += run.output.len();
                    if !out.write(run.output.as_bytes()).await? {
                        return Ok(super::broken_pipe());
                    }
                    run.output.clear();
                }
                let Some(line) = lines.next().await? else {
                    break;
                };
                number += 1;
                flow = run.line(STDIN_NAME, number, &String::from_utf8_lossy(&line))?;
                if !matches!(flow, Flow::Next) {
                    break;
                }
            }
        }
        if let Flow::TooMuch = flow {
            let mut result = cap_exceeded("bc", run.output, "output byte", BC_MAX_OUTPUT_BYTES);
            run.stderr.push_str(&result.stderr.text_lossy());
            result.stderr = run.stderr.into();
            return Ok(result);
        }
        if let Some(message) = unavailable
            && matches!(flow, Flow::Next)
        {
            run.stderr.push_str(&message);
            run.exit_code = 1;
        }

        Ok(ExecResult {
            stdout: run.output.into(),
            stderr: run.stderr.into(),
            exit_code: run.exit_code,
            ..Default::default()
        })
    }

    fn llm_hint(&self) -> Option<&'static str> {
        Some("bc: Arbitrary-precision calculator. Use 'echo \"scale=2; 1/3\" | bc' for decimals.")
    }
}

/// What comes after a line.
enum Flow {
    Next,
    /// `quit`, `halt`, or one of our own caps.
    Stop,
    /// More output than bashkit allows.
    TooMuch,
}

/// One run of bc over all its inputs.
///
/// Like GNU, a statement that fails is reported and the next line runs; only
/// a missing file or one of our own caps fails the command.
struct Run {
    state: BcState,
    line_length: usize,
    /// Not printed yet.
    output: String,
    /// Bytes printed before `output`.
    printed: usize,
    stderr: String,
    exit_code: i32,
}

impl Run {
    fn line(&mut self, name: &str, number: usize, line: &str) -> Result<Flow> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Ok(Flow::Next);
        }
        // bc quits when it reads `quit`, before it runs that line.
        if line.split(';').any(|stmt| stmt.trim() == "quit") {
            return Ok(Flow::Stop);
        }
        for stmt in line.split(';') {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            if stmt == "halt" {
                return Ok(Flow::Stop);
            }
            match self.state.execute_statement(stmt) {
                Ok(Some(val)) => {
                    push_wrapped(&mut self.output, &val, self.line_length);
                    // THREAT[TM-DOS-162]: one short name can print a
                    // huge number again and again.
                    if self.printed + self.output.len() > BC_MAX_OUTPUT_BYTES {
                        return Ok(Flow::TooMuch);
                    }
                }
                Ok(None) => {} // assignment, no output
                Err(BcError::Limit(e)) => return Err(e),
                Err(BcError::Message(e)) => {
                    if self.stderr.len() < MAX_DIAGNOSTIC_BYTES {
                        self.stderr.push_str(&format!("{name} {number}: {e}\n"));
                    }
                    break;
                }
                Err(BcError::Cap(e)) => {
                    self.stderr.push_str(&format!("{name} {number}: {e}\n"));
                    self.exit_code = 1;
                    return Ok(Flow::Stop);
                }
            }
        }
        Ok(Flow::Next)
    }
}

/// What GNU calls standard input in diagnostics.
const STDIN_NAME: &str = "(standard_in)";

/// Error text kept per run; a script of bad lines is one message per line.
const MAX_DIAGNOSTIC_BYTES: usize = 4096;

/// Does an operand that names no file read as an expression (`1+2`,
/// `scale=2;...`, `sqrt(2)`) rather than as a mistyped file name?
fn is_expression(operand: &str) -> bool {
    let text = operand.trim_start();
    text.starts_with(|c: char| c.is_ascii_digit() || "(.-+".contains(c))
        && !text.starts_with("./")
        && !text.starts_with("..")
        || text.contains(['=', '('])
}

/// Why a statement failed: a bc diagnostic, one of bashkit's own caps, or the
/// request budget ran out.
enum BcError {
    Message(String),
    Cap(String),
    Limit(crate::Error),
}

impl From<String> for BcError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for BcError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}

type BcResult<T> = std::result::Result<T, BcError>;

/// GNU bc's output width: 70, or `BC_LINE_LENGTH`, where 0 means no wrapping
/// and other values below 3 are ignored.
fn output_line_length(value: Option<&String>) -> usize {
    match value.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => 0,
        Some(n) if n >= 3 => n,
        _ => 70,
    }
}

/// Append one result line, split with `\` as GNU bc does for long numbers.
fn push_wrapped(output: &mut String, value: &str, line_length: usize) {
    let mut rest = value;
    if line_length > 0 {
        // GNU leaves room for the `\` and one more column.
        let width = line_length - 2;
        while rest.len() > width {
            // Results are ASCII, so any index is a character boundary.
            let (line, tail) = rest.split_at(width);
            output.push_str(line);
            output.push_str("\\\n");
            rest = tail;
        }
    }
    output.push_str(rest);
    output.push('\n');
}

fn pow10(exp: usize) -> BigInt {
    // Callers bound `exp` by BC_MAX_DIGITS plus small guards.
    BigInt::from(10).pow(u32::try_from(exp).unwrap_or(u32::MAX))
}

/// Upper estimate of the decimal digits of `n`.
fn digits(n: &BigInt) -> usize {
    usize::try_from(n.bits() * 30_103 / 100_000)
        .unwrap_or(usize::MAX)
        .saturating_add(1)
}

/// log10 of `|n|`, or 0 for 0.
fn log10(n: &BigInt) -> f64 {
    let shift = n.bits().saturating_sub(u64::from(f64::MANTISSA_DIGITS));
    let top = u64::try_from(n.magnitude() >> shift).unwrap_or(u64::MAX);
    (top.max(1) as f64).log10() + shift as f64 * std::f64::consts::LOG10_2
}

/// An exact decimal: `int / 10^scale`.
#[derive(Debug, Clone)]
struct Num {
    int: BigInt,
    scale: usize,
}

impl Num {
    fn integer(n: impl Into<BigInt>) -> Self {
        Self {
            int: n.into(),
            scale: 0,
        }
    }

    fn bool(b: bool) -> Self {
        Self::integer(u8::from(b))
    }

    fn parse(text: &str, state: &BcState) -> BcResult<Self> {
        let bad = || BcError::from(format!("parse error: {text}"));
        let (int, frac) = text.split_once('.').unwrap_or((text, ""));
        if int.len() + frac.len() > BC_MAX_DIGITS {
            return Err(too_large());
        }
        let scale = frac.len();
        let len = int.len() + scale;
        state.charge(len, len)?;
        // A lone digit always has its face value (ibase=A resets to ten).
        // In longer numbers bc clamps each digit to the current base.
        let base = state.ibase;
        let mut digits = Vec::with_capacity(len);
        for c in int.chars().chain(frac.chars()) {
            let d = c.to_digit(36).ok_or_else(bad)?;
            if text.len() == 1 {
                return Ok(Self::integer(d));
            }
            digits.push(d.min(base - 1) as u8);
        }
        if digits.is_empty() {
            return Err(bad());
        }
        let mut int = BigInt::from_radix_be(Sign::Plus, &digits, base).ok_or_else(bad)?;
        if base != 10 && scale != 0 {
            int = int * pow10(scale) / BigInt::from(base).pow(scale as u32);
        }
        Ok(Self { int, scale })
    }

    fn is_zero(&self) -> bool {
        self.int.sign() == Sign::NoSign
    }

    /// The same value at `scale` digits, cut off toward zero.
    fn at_scale(&self, scale: usize) -> BigInt {
        match scale.cmp(&self.scale) {
            Ordering::Equal => self.int.clone(),
            Ordering::Greater => &self.int * pow10(scale - self.scale),
            Ordering::Less => &self.int / pow10(self.scale - scale),
        }
    }

    fn truncated(&self, scale: usize) -> Self {
        Self {
            int: self.at_scale(scale),
            scale,
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let scale = self.scale.max(other.scale);
        self.at_scale(scale).cmp(&other.at_scale(scale))
    }

    /// GNU `length()`: significant digits, or the scale of a pure fraction.
    fn length(&self) -> usize {
        self.int.magnitude().to_string().len().max(self.scale)
    }

    /// bc prints no zero before the point, and plain `0` for any zero.
    fn format(&self, base: u32) -> String {
        if self.is_zero() {
            return "0".to_string();
        }
        let mut scale = self.scale;
        let mut n = self.int.magnitude().clone();
        if base != 10 && scale != 0 {
            // Use the fewest fractional digits that preserve decimal precision.
            let denominator = pow10(scale).into_parts().1;
            scale = (scale as f64 / f64::from(base).log10()).ceil() as usize;
            let mut factor = bigdecimal::num_bigint::BigUint::from(base).pow(scale as u32);
            if factor < denominator {
                factor *= base;
                scale += 1;
            }
            n = n * factor / denominator;
        }
        let mut text = n.to_str_radix(base);
        text.make_ascii_uppercase();
        if scale > 0 {
            if text.len() < scale {
                text.insert_str(0, &"0".repeat(scale - text.len()));
            }
            text.insert(text.len() - scale, '.');
        }
        if self.int.sign() == Sign::Minus {
            text.insert(0, '-');
        }
        text
    }
}

fn too_large() -> BcError {
    BcError::Cap(format!(
        "number too large: maximum is {BC_MAX_DIGITS} digits"
    ))
}

struct BcState {
    ibase: u32,
    obase: u32,
    scale: usize,
    variables: std::collections::HashMap<String, Num>,
    variable_bytes: usize,
    budget: Option<ExecutionBudget>,
}

impl BcState {
    fn new(default_scale: usize, budget: Option<ExecutionBudget>) -> Self {
        Self {
            ibase: 10,
            obase: 10,
            scale: default_scale,
            variables: std::collections::HashMap::new(),
            variable_bytes: 0,
            budget,
        }
    }

    /// Admit an operation on numbers of `a` and `b` digits.
    // THREAT[TM-DOS-162]: big-number work grows with the product of the
    // operand sizes, so it is charged that way before it runs.
    fn charge(&self, a: usize, b: usize) -> BcResult<()> {
        if a > BC_MAX_DIGITS || b > BC_MAX_DIGITS {
            return Err(too_large());
        }
        if let Some(budget) = &self.budget {
            budget
                .consume_work(1 + (a as u64 * b as u64) / 4_000)
                .map_err(|e| BcError::Limit(e.into()))?;
        }
        Ok(())
    }

    fn execute_statement(&mut self, stmt: &str) -> BcResult<Option<String>> {
        // Check for assignment (simple: var=expr)
        if let Some(eq_pos) = stmt.find('=') {
            let lhs = stmt[..eq_pos].trim();
            // Make sure it's not == or != or <= or >=
            let is_comparison = stmt[eq_pos + 1..].starts_with('=');
            if !is_comparison && is_valid_identifier(lhs) {
                let val = self.evaluate_expr(stmt[eq_pos + 1..].trim())?;
                self.assign(lhs, val)?;
                return Ok(None);
            }
        }

        // Expression - evaluate and return result
        let val = self.evaluate_expr(stmt)?;
        let size = digits(&val.int).max(val.scale);
        self.charge(size, size)?;
        Ok(Some(val.format(self.obase)))
    }

    fn assign(&mut self, name: &str, val: Num) -> BcResult<()> {
        if matches!(name, "ibase" | "obase") {
            let base = u32::try_from(val.at_scale(0))
                .ok()
                .filter(|n| (2..=16).contains(n))
                .ok_or_else(|| BcError::Cap(format!("{name} must be between 2 and 16")))?;
            if name == "ibase" {
                self.ibase = base;
            } else {
                self.obase = base;
            }
            return Ok(());
        }
        if name == "scale" {
            let val = val.at_scale(0);
            if val.sign() == Sign::Minus {
                return Err("negative scale".into());
            }
            self.scale = usize::try_from(&val)
                .ok()
                .filter(|v| *v <= BC_MAX_SCALE)
                .ok_or_else(|| {
                    BcError::Cap(format!("scale too large: maximum is {BC_MAX_SCALE}"))
                })?;
            return Ok(());
        }
        // THREAT[TM-DOS-162]: each short `aN=x` may copy a huge number.
        let size = |name: &str, n: &Num| name.len() + 64 + n.int.bits() as usize / 8;
        let old = self.variables.get(name).map_or(0, |n| size(name, n));
        let total = self.variable_bytes - old + size(name, &val);
        if total > BC_MAX_VARIABLE_BYTES {
            return Err(BcError::Cap("variables use too much memory".to_string()));
        }
        self.variable_bytes = total;
        self.variables.insert(name.to_string(), val);
        Ok(())
    }

    fn evaluate_expr(&self, expr: &str) -> BcResult<Num> {
        let tokens = tokenize(expr, self)?;
        let mut parser = ExprParser::new(&tokens, self);
        let val = parser.parse_comparison()?;
        if parser.pos < tokens.len() {
            return Err("parse error".into());
        }
        Ok(val)
    }

    // ----- arithmetic: each result's scale follows POSIX bc -----

    /// Charge an operation that aligns both operands to a common scale.
    fn charge_aligned(&self, a: &Num, b: &Num) -> BcResult<()> {
        let scale = a.scale.max(b.scale);
        self.charge(
            digits(&a.int) + scale - a.scale,
            digits(&b.int) + scale - b.scale,
        )
    }

    fn compare(&self, a: &Num, b: &Num) -> BcResult<Ordering> {
        self.charge_aligned(a, b)?;
        Ok(a.compare(b))
    }

    fn add(&self, a: &Num, b: &Num) -> BcResult<Num> {
        self.charge_aligned(a, b)?;
        let scale = a.scale.max(b.scale);
        Ok(Num {
            int: a.at_scale(scale) + b.at_scale(scale),
            scale,
        })
    }

    fn mul(&self, a: &Num, b: &Num) -> BcResult<Num> {
        self.charge(digits(&a.int), digits(&b.int))?;
        let full = Num {
            int: &a.int * &b.int,
            scale: a.scale + b.scale,
        };
        self.charge(digits(&full.int), 1)?;
        Ok(full.truncated(full.scale.min(self.scale.max(a.scale).max(b.scale))))
    }

    fn div(&self, a: &Num, b: &Num) -> BcResult<Num> {
        self.div_at(a, b, self.scale)
    }

    fn div_at(&self, a: &Num, b: &Num, scale: usize) -> BcResult<Num> {
        if b.is_zero() {
            return Err("divide by zero".into());
        }
        let up = scale + b.scale;
        self.charge(digits(&a.int) + up, digits(&b.int) + a.scale)?;
        let int = if up >= a.scale {
            &a.int * pow10(up - a.scale) / &b.int
        } else {
            &a.int / (&b.int * pow10(a.scale - up))
        };
        Ok(Num { int, scale })
    }

    /// `a - (a/b)*b` with the quotient at the current scale.
    fn rem(&self, a: &Num, b: &Num) -> BcResult<Num> {
        let quotient = self.div(a, b)?;
        self.charge(digits(&quotient.int), digits(&b.int))?;
        let product = Num {
            int: -(quotient.int * &b.int),
            scale: quotient.scale + b.scale,
        };
        self.add(a, &product)
    }

    fn pow(&self, base: &Num, exp: &Num) -> BcResult<Num> {
        // GNU bc ignores the fraction of an exponent (with a warning).
        let exp = exp.at_scale(0);
        if exp.sign() == Sign::NoSign {
            return Ok(Num::integer(1));
        }
        let count = u32::try_from(exp.magnitude()).map_err(|_| too_large())?;
        // THREAT[TM-DOS-162]: reject a huge power before computing it.
        // `log10` is exact enough here, and a float-to-int cast saturates.
        let result_digits = (log10(&base.int) * f64::from(count)) as usize + 1;
        let result_digits = result_digits.max(base.scale.saturating_mul(count as usize));
        self.charge(result_digits, result_digits)?;
        let full = Num {
            int: base.int.pow(count),
            scale: base.scale * count as usize,
        };
        if exp.sign() == Sign::Minus {
            return self.div(&Num::integer(1), &full);
        }
        Ok(full.truncated(full.scale.min(self.scale.max(base.scale))))
    }

    fn sqrt(&self, n: &Num) -> BcResult<Num> {
        if n.int.sign() == Sign::Minus {
            return Err("square root of negative number".into());
        }
        // GNU returns these two without a scale.
        if n.is_zero() || n.compare(&Num::integer(1)) == Ordering::Equal {
            return Ok(n.truncated(0));
        }
        let scale = self.scale.max(n.scale);
        let size = digits(&n.int) + 2 * scale - n.scale;
        self.charge(size, size)?;
        Ok(Num {
            int: n.at_scale(2 * scale).sqrt(),
            scale,
        })
    }

    // ----- math library -----
    //
    // Fixed-point series on integers scaled by `one` = 10^p, where p exceeds
    // the result's scale by enough guard digits that truncation is exact.

    /// Admit a series of about `p` steps on numbers of `p` digits.
    fn charge_series(&self, p: usize) -> BcResult<()> {
        self.charge(p, p)?;
        if let Some(budget) = &self.budget {
            let units = (p as u64).saturating_pow(3) / 4_000;
            budget
                .consume_work(units)
                .map_err(|e| BcError::Limit(e.into()))?;
        }
        Ok(())
    }

    fn exp(&self, x: &Num) -> BcResult<Num> {
        let whole = i64::try_from(x.at_scale(0)).map_err(|_| too_large())?;
        // e^x has about x/2.3 integer digits.
        let int_digits = whole.unsigned_abs() as usize / 2;
        if int_digits > BC_MAX_DIGITS {
            return if whole < 0 {
                Ok(Num {
                    int: BigInt::ZERO,
                    scale: self.scale,
                })
            } else {
                Err(too_large())
            };
        }
        // Halve until below 1, then square back; each square doubles the error.
        let halvings = (u64::BITS - whole.unsigned_abs().leading_zeros()) as usize + 4;
        let p = self.scale + int_digits + halvings + GUARD;
        self.charge_series(p)?;
        for _ in 0..halvings {
            self.charge(p, p)?;
        }
        let one = pow10(p);
        let x_abs = Num {
            int: x.int.magnitude().clone().into(),
            scale: x.scale,
        };
        let r = x_abs.at_scale(p) >> halvings;
        let mut sum = one.clone();
        let mut term = one.clone();
        let mut n = 1u32;
        while term.sign() != Sign::NoSign {
            term = term * &r / &one / n;
            sum += &term;
            n += 1;
        }
        for _ in 0..halvings {
            sum = &sum * &sum / &one;
        }
        if x.int.sign() == Sign::Minus {
            sum = &one * &one / sum;
        }
        Ok(Num { int: sum, scale: p }.truncated(self.scale))
    }

    fn ln(&self, x: &Num) -> BcResult<Num> {
        if x.int.sign() != Sign::Plus {
            return Err("log of non-positive number".into());
        }
        // Take square roots until x is near 1; each one doubles the result.
        let p = self.scale + x.scale + GUARD * 2;
        let size = digits(&x.int) + p;
        self.charge(size, size)?;
        self.charge_series(p)?;
        let one = pow10(p);
        let (low, high) = (&one * 3 / 4, &one * 5 / 4);
        let mut y = x.at_scale(p);
        let mut roots = 0usize;
        while y < low || y > high {
            self.charge(size, size)?;
            y = (y * &one).sqrt();
            roots += 1;
        }
        // ln y = 2 atanh((y-1)/(y+1))
        let z = (&y - &one) * &one / (&y + &one);
        let sum = odd_series(&z, &one, false) << (roots + 1);
        Ok(Num { int: sum, scale: p }.truncated(self.scale))
    }

    fn sin_cos(&self, x: &Num, cos: bool) -> BcResult<Num> {
        let p = self.scale + digits(&x.int) + GUARD;
        self.charge_series(p)?;
        let one = pow10(p);
        let x = x.at_scale(p) % (pi(&one) * 2);
        let square = &x * &x / &one;
        let (mut term, mut n) = if cos { (one.clone(), 0u32) } else { (x, 1) };
        let mut sum = term.clone();
        while term.sign() != Sign::NoSign {
            term = -(term * &square / &one / ((n + 1) * (n + 2)));
            sum += &term;
            n += 2;
        }
        Ok(Num { int: sum, scale: p }.truncated(self.scale))
    }

    fn atan(&self, x: &Num) -> BcResult<Num> {
        let p = self.scale + GUARD;
        let size = p + digits(&x.int);
        self.charge(size, size)?;
        self.charge_series(p)?;
        let one = pow10(p);
        let mut y = x.at_scale(p);
        let inverted = *y.magnitude() > *one.magnitude();
        if inverted {
            y = &one * pow10(x.scale) / &x.int;
        }
        // atan y = 2 atan(y / (1 + sqrt(1 + y^2))), twice.
        for _ in 0..2 {
            let root = (&one * &one + &y * &y).sqrt();
            y = &y * &one / (&one + root);
        }
        let mut sum = odd_series(&y, &one, true) * 4;
        if inverted {
            let half_pi: BigInt = pi(&one) / 2;
            sum = if x.int.sign() == Sign::Minus {
                -half_pi
            } else {
                half_pi
            } - sum;
        }
        Ok(Num { int: sum, scale: p }.truncated(self.scale))
    }
}

/// Extra digits carried by the math library beyond the asked scale.
const GUARD: usize = 12;

/// `x + x^3/3 + x^5/5 + ...`, with alternating signs if asked.
fn odd_series(x: &BigInt, one: &BigInt, alternate: bool) -> BigInt {
    let square = x * x / one;
    let mut power = x.clone();
    let mut sum = x.clone();
    let mut n = 3u32;
    while power.sign() != Sign::NoSign {
        power = power * &square / one;
        if alternate {
            power = -power;
        }
        sum += &power / n;
        n += 2;
    }
    sum
}

/// Machin's formula: pi = 16 atan(1/5) - 4 atan(1/239).
fn pi(one: &BigInt) -> BigInt {
    let inner = one * pow10(GUARD);
    let atan_inv = |n: u32| odd_series(&(&inner / n), &inner, true);
    (atan_inv(5) * 16 - atan_inv(239) * 4) / pow10(GUARD)
}

fn is_valid_identifier(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Debug, Clone)]
enum Token {
    Number(Num),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

fn tokenize(expr: &str, state: &BcState) -> BcResult<Vec<Token>> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            ' ' | '\t' | '\r' => i += 1,
            '0'..='9' | 'A'..='Z' | '.' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_digit()
                        || chars[i].is_ascii_uppercase()
                        || chars[i] == '.')
                {
                    i += 1;
                }
                let num_str: String = chars[start..i].iter().collect();
                tokens.push(Token::Number(Num::parse(&num_str, state)?));
            }
            'a'..='z' | '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                tokens.push(Token::Ident(ident));
            }
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Ne);
                i += 2;
            }
            '<' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Le);
                i += 2;
            }
            '>' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Ge);
                i += 2;
            }
            '=' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Eq);
                i += 2;
            }
            '<' => {
                tokens.push(Token::Lt);
                i += 1;
            }
            '>' => {
                tokens.push(Token::Gt);
                i += 1;
            }
            c => return Err(format!("illegal character: {}", c).into()),
        }
    }

    Ok(tokens)
}

struct ExprParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    state: &'a BcState,
}

impl<'a> ExprParser<'a> {
    fn new(tokens: &'a [Token], state: &'a BcState) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
            state,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        self.pos += 1;
        tok
    }

    /// Run `f` one nesting level deeper.
    // THREAT[TM-DOS-162]: `((((...` and `----...` recurse on the native stack.
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> BcResult<T>) -> BcResult<T> {
        if self.depth >= BC_MAX_NESTING {
            return Err(BcError::Cap("expression nested too deeply".to_string()));
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn parse_comparison(&mut self) -> BcResult<Num> {
        let mut left = self.parse_additive()?;
        while let Some(tok) = self.peek() {
            let test: fn(Ordering) -> bool = match tok {
                Token::Eq => Ordering::is_eq,
                Token::Ne => Ordering::is_ne,
                Token::Lt => Ordering::is_lt,
                Token::Gt => Ordering::is_gt,
                Token::Le => Ordering::is_le,
                Token::Ge => Ordering::is_ge,
                _ => break,
            };
            self.advance();
            let right = self.parse_additive()?;
            left = Num::bool(test(self.state.compare(&left, &right)?));
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> BcResult<Num> {
        let mut left = self.parse_multiplicative()?;
        while let Some(tok) = self.peek() {
            let negate = match tok {
                Token::Plus => false,
                Token::Minus => true,
                _ => break,
            };
            self.advance();
            let mut right = self.parse_multiplicative()?;
            if negate {
                right.int = -right.int;
            }
            left = self.state.add(&left, &right)?;
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> BcResult<Num> {
        let mut left = self.parse_power()?;
        while let Some(tok) = self.peek() {
            let op = match tok {
                Token::Star => BcState::mul,
                Token::Slash => BcState::div,
                Token::Percent => BcState::rem,
                _ => break,
            };
            self.advance();
            let right = self.parse_power()?;
            left = op(self.state, &left, &right)?;
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> BcResult<Num> {
        let base = self.parse_unary()?;
        if let Some(Token::Caret) = self.peek() {
            self.advance();
            let exp = self.nested(Self::parse_power)?; // right-associative
            self.state.pow(&base, &exp)
        } else {
            Ok(base)
        }
    }

    fn parse_unary(&mut self) -> BcResult<Num> {
        if let Some(Token::Minus) = self.peek() {
            self.advance();
            let mut val = self.nested(Self::parse_unary)?;
            val.int = -val.int;
            return Ok(val);
        }
        if let Some(Token::Plus) = self.peek() {
            self.advance();
            return self.nested(Self::parse_unary);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> BcResult<Num> {
        match self.peek().cloned() {
            Some(Token::Number(n)) => {
                self.advance();
                Ok(n)
            }
            Some(Token::Ident(name)) => {
                self.advance();
                // Check for function call
                if let Some(Token::LParen) = self.peek() {
                    self.advance(); // consume (
                    let arg = self.nested(Self::parse_comparison)?;
                    match self.peek() {
                        Some(Token::RParen) => {
                            self.advance();
                        }
                        _ => return Err("missing )".into()),
                    }
                    return self.call_function(&name, arg);
                }
                if name == "ibase" {
                    return Ok(Num::integer(self.state.ibase));
                }
                if name == "obase" {
                    return Ok(Num::integer(self.state.obase));
                }
                // Variable lookup
                if name == "scale" {
                    return Ok(Num::integer(self.state.scale));
                }
                Ok(self
                    .state
                    .variables
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| Num::integer(0)))
            }
            Some(Token::LParen) => {
                self.advance();
                let val = self.nested(Self::parse_comparison)?;
                match self.peek() {
                    Some(Token::RParen) => {
                        self.advance();
                    }
                    _ => return Err("missing )".into()),
                }
                Ok(val)
            }
            _ => Err("parse error".into()),
        }
    }

    fn call_function(&self, name: &str, arg: Num) -> BcResult<Num> {
        match name {
            "s" => self.state.sin_cos(&arg, false),
            "c" => self.state.sin_cos(&arg, true),
            "a" => self.state.atan(&arg),
            "l" => self.state.ln(&arg),
            "e" => self.state.exp(&arg),
            "sqrt" => self.state.sqrt(&arg),
            "scale" => Ok(Num::integer(arg.scale)),
            "length" => {
                self.state.charge(digits(&arg.int), digits(&arg.int))?;
                Ok(Num::integer(arg.length()))
            }
            _ => Err(format!("undefined function: {}", name).into()),
        }
    }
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

    async fn run_bc(input: &str, args: &[&str]) -> ExecResult {
        let (fs, mut cwd, mut variables) = setup().await;
        let env = HashMap::new();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context::new_for_test(
            &args,
            &env,
            &mut variables,
            &mut cwd,
            fs.clone(),
            Some(input),
        );
        Bc.execute(ctx).await.unwrap()
    }

    // ==================== basic arithmetic ====================

    #[tokio::test]
    async fn bc_addition() {
        let result = run_bc("1+2\n", &[]).await;
        assert_eq!(result.stdout, "3\n");
    }

    #[tokio::test]
    async fn bc_subtraction() {
        let result = run_bc("10-3\n", &[]).await;
        assert_eq!(result.stdout, "7\n");
    }

    #[tokio::test]
    async fn bc_multiplication() {
        let result = run_bc("6*7\n", &[]).await;
        assert_eq!(result.stdout, "42\n");
    }

    #[tokio::test]
    async fn bc_division_integer() {
        let result = run_bc("10/3\n", &[]).await;
        assert_eq!(result.stdout, "3\n"); // scale=0 truncates
    }

    #[tokio::test]
    async fn bc_modulo() {
        let result = run_bc("10%3\n", &[]).await;
        assert_eq!(result.stdout, "1\n");
    }

    #[tokio::test]
    async fn bc_power() {
        let result = run_bc("2^10\n", &[]).await;
        assert_eq!(result.stdout, "1024\n");
    }

    // ==================== scale ====================

    #[tokio::test]
    async fn bc_scale_division() {
        let result = run_bc("scale=2; 10/3\n", &[]).await;
        assert_eq!(result.stdout, "3.33\n");
    }

    #[tokio::test]
    async fn bc_scale_4() {
        let result = run_bc("scale=4; 1/3\n", &[]).await;
        assert_eq!(result.stdout, ".3333\n");
    }

    #[tokio::test]
    async fn bc_financial_calc() {
        let result = run_bc("scale=2; 100.50 * 1.0825\n", &[]).await;
        assert_eq!(result.stdout, "108.7912\n");
    }

    #[tokio::test]
    async fn bc_rejects_excessive_scale() {
        let result = run_bc("scale=65536; 1\n", &[]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("scale too large"));
        assert_eq!(result.stdout, "");
    }

    // ==================== comparisons ====================

    #[tokio::test]
    async fn bc_compare_equal() {
        let result = run_bc("5==5\n", &[]).await;
        assert_eq!(result.stdout, "1\n");
    }

    #[tokio::test]
    async fn bc_compare_not_equal() {
        let result = run_bc("5!=3\n", &[]).await;
        assert_eq!(result.stdout, "1\n");
    }

    #[tokio::test]
    async fn bc_compare_less() {
        let result = run_bc("3<5\n", &[]).await;
        assert_eq!(result.stdout, "1\n");
    }

    // ==================== math library (-l) ====================

    #[tokio::test]
    async fn bc_math_lib_scale() {
        let result = run_bc("1/3\n", &["-l"]).await;
        // -l sets scale=20
        assert_eq!(result.stdout, ".33333333333333333333\n");
    }

    #[tokio::test]
    async fn bc_sqrt() {
        let result = run_bc("scale=4; sqrt(2)\n", &[]).await;
        assert_eq!(result.stdout, "1.4142\n");
    }

    // ==================== variables ====================

    #[tokio::test]
    async fn bc_variable_assignment() {
        let result = run_bc("x=5; x*2\n", &[]).await;
        assert_eq!(result.stdout, "10\n");
    }

    // ==================== parentheses ====================

    #[tokio::test]
    async fn bc_parentheses() {
        let result = run_bc("(2+3)*4\n", &[]).await;
        assert_eq!(result.stdout, "20\n");
    }

    // ==================== negative numbers ====================

    #[tokio::test]
    async fn bc_negative() {
        let result = run_bc("-5+3\n", &[]).await;
        assert_eq!(result.stdout, "-2\n");
    }

    // ==================== errors ====================

    #[tokio::test]
    async fn bc_errors_keep_the_other_results() {
        // GNU reports the statement, runs the next line and exits 0; the
        // results before the error used to be dropped.
        let result = run_bc("1+1\n1/0\n2+\n4\n", &[]).await;
        assert_eq!(result.stdout, "2\n4\n");
        assert_eq!(
            result.stderr,
            "(standard_in) 2: divide by zero\n(standard_in) 3: parse error\n"
        );
        assert_eq!(result.exit_code, 0);
        // One of our own caps ends the run and fails it.
        let result = run_bc("1\n9^999999999\n2\n", &[]).await;
        assert_eq!(result.stdout, "1\n");
        assert_eq!(result.exit_code, 1);
    }

    #[tokio::test]
    async fn bc_quit_and_halt_end_the_run() {
        assert_eq!(run_bc("1\nquit\n2\n", &[]).await.stdout, "1\n");
        assert_eq!(run_bc("1;halt;2\n3\n", &[]).await.stdout, "1\n");
    }

    #[tokio::test]
    async fn bc_reads_files_then_stdin() {
        let mut bash = crate::Bash::new();
        let r = bash
            .exec("echo '1+1' > a; echo 'x=5' > b; echo 'x*2' | bc a b; bc a </dev/null")
            .await
            .unwrap();
        assert_eq!(r.stdout, "2\n10\n2\n");
        // A missing file printed nothing and exited 0.
        let r = bash.exec("bc a nope b </dev/null").await.unwrap();
        assert_eq!(r.stdout, "2\n");
        assert_eq!(r.stderr, "File nope is unavailable.\n");
        assert_eq!(r.exit_code, 1);
        let r = bash.exec("bc nope").await.unwrap();
        assert_eq!(r.exit_code, 1);
        let r = bash.exec("bc '1+2'; bc 'scale=1; 1/2'").await.unwrap();
        assert_eq!(r.stdout, "3\n.5\n");
    }

    #[tokio::test]
    async fn bc_empty_input() {
        let result = run_bc("", &[]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "");
    }

    #[tokio::test]
    async fn bc_bounds_untrusted_input() {
        // THREAT[TM-DOS-162]: every one of these is a short script.
        let deep = 200_000;
        for (input, message) in [
            ("9^999999999\n".to_string(), "number too large"),
            ("9^9^9^9\n".to_string(), "number too large"),
            ("1.5^-999999999\n".to_string(), "number too large"),
            ("e(999999999)\n".to_string(), "number too large"),
            (format!("{}\n", "9".repeat(100_001)), "number too large"),
            (format!("{}1\n", "(".repeat(deep)), "nested too deeply"),
            (format!("{}1\n", "-".repeat(deep)), "nested too deeply"),
            (format!("1{}\n", "^1".repeat(deep)), "nested too deeply"),
            (format!("{}1\n", "s(".repeat(deep)), "nested too deeply"),
            (
                (0..400).fold("x=9^100000\n".to_string(), |s, i| s + &format!("a{i}=x\n")),
                "variables use too much memory",
            ),
            (
                format!("x=9^100000\n{}", "x\n".repeat(200)),
                "output byte limit",
            ),
        ] {
            let result = run_bc(&input, &[]).await;
            assert_eq!(result.exit_code, 1, "{message}");
            assert!(
                result.stderr.contains(message),
                "{message}: {}",
                result.stderr
            );
            assert!(result.stdout.len() <= BC_MAX_OUTPUT_BYTES + 200_000);
        }
    }

    // ==================== multiple expressions ====================

    #[tokio::test]
    async fn bc_multiple_lines() {
        let result = run_bc("1+1\n2+2\n3+3\n", &[]).await;
        assert_eq!(result.stdout, "2\n4\n6\n");
    }

    // TM-INF-022: garbage input stderr must not leak parser Debug shapes.
    #[tokio::test]
    async fn no_leak_garbage_input() {
        let r =
            crate::builtins::debug_leak_check::run(r#"echo 'not an expression {{{' | bc"#).await;
        crate::builtins::debug_leak_check::assert_no_leak(
            &r,
            "bc_garbage",
            &["ParseFloatError", "ParseIntError"],
        );
    }
}
