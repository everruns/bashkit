//! join builtin command - join lines of two sorted files on a common field
//!
//! Decisions: GNU semantics. Without `-t`, fields are separated by runs of
//! blanks (leading blanks ignored) and output uses one space; with `-t C`
//! every `C` separates and output uses `C`. Equal keys pair as a cartesian
//! product. `-e` fills missing fields only where `-o` names them, as in GNU.
//! Decisions: generated output and parsed rows own shared-budget capacity;
//! scans and emissions charge work before copying, including suppressed rows.
//! Each input is read a line at a time, and only lines with the same key are
//! kept, so that a live stdin is answered as it comes.
//! Lines are bytes, so non-UTF-8 input and CR are kept (see `byte_text`).

use std::borrow::Cow;
use std::ops::Range;

use async_trait::async_trait;

use super::byte_text::{LineSource, LiveLines, find};
use super::{Builtin, Context, StdoutStream, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::limits::{BudgetedBytes, BudgetedVec, ExecutionBudget, ExecutionBudgetLease};

/// The join builtin command.
///
/// Usage: join [OPTION]... FILE1 FILE2
///
/// Join lines of two sorted files on a common field (default: first field).
pub struct Join;

/// One `-o` item: the join field, or field `M` (1-based) of file `N`.
#[derive(Clone, Copy)]
enum OutField {
    Key,
    Field(usize, usize),
}

struct JoinOptions {
    field1: usize,                 // 1-based field number for file1
    field2: usize,                 // 1-based field number for file2
    separator: Option<Vec<u8>>,    // None: blank runs
    unpaired: [bool; 2],           // -a / -v: print unpairable lines of file 1/2
    only_unpaired: bool,           // -v: suppress joined lines
    empty: Option<String>,         // -e: replacement for missing fields
    format: Option<Vec<OutField>>, // -o
    auto_format: bool,             // -o auto
    ignore_case: bool,             // -i
    header: bool,                  // --header
    check_order: Option<bool>,     // --check-order, --nocheck-order
}

/// Which of the two inputs were found out of order (GNU `check_order`).
struct OrderCheck<'a> {
    files: [&'a str; 2],
    option: Option<bool>,
    /// A line had no partner: only then does it matter by default.
    unpaired: bool,
    reported: [bool; 2],
    stderr: String,
    /// The first line of each input is a header.
    header: bool,
}

impl<'a> OrderCheck<'a> {
    fn new(files: [&'a str; 2], opts: &JoinOptions) -> Self {
        Self {
            files,
            option: opts.check_order,
            unpaired: false,
            reported: [false; 2],
            stderr: String::new(),
            header: opts.header,
        }
    }

    /// The next line of input `file` is read: compare it with the key before
    /// it. False when `--check-order` ends the run.
    fn read(
        &mut self,
        file: usize,
        before: &[u8],
        side: &Side<'_>,
        opts: &JoinOptions,
        budget: Option<&ExecutionBudget>,
    ) -> Result<bool> {
        let Some(line) = &side.line else {
            return Ok(true);
        };
        if side.number <= 1 + usize::from(self.header) || self.reported[file] {
            return Ok(true);
        }
        work(budget, 1 + before.len().min(line.key.len()) as u64)?;
        if !self.option.unwrap_or(self.unpaired) || *before <= *line.key {
            return Ok(true);
        }
        self.reported[file] = true;
        // THREAT[TM-DOS-138]: a line may be as long as the input.
        let sep = opts.separator.as_deref().unwrap_or(b" ");
        let mut text = Vec::new();
        for field in line.fields() {
            if text.len() > MAX_REPORTED_LINE {
                break;
            }
            if !text.is_empty() {
                text.extend_from_slice(sep);
            }
            text.extend_from_slice(&field[..field.len().min(MAX_REPORTED_LINE)]);
        }
        self.stderr.push_str(&super::cap_diagnostic(
            format!(
                "join: {}:{}: is not sorted: {}\n",
                self.files[file],
                side.number,
                String::from_utf8_lossy(&text)
            ),
            MAX_REPORTED_LINE,
        ));
        Ok(self.option != Some(true))
    }
}

/// Most bytes of an unsorted line shown in the message about it.
const MAX_REPORTED_LINE: usize = 1024;

const USAGE: &str = "Usage: join [OPTION]... FILE1 FILE2\nJoin lines of two sorted files on a common field.\n\n  -a FILENUM\talso print unpairable lines from file FILENUM\n  -e EMPTY\treplace missing input fields with EMPTY\n  -i, --ignore-case\tignore differences in case when comparing fields\n  -j FIELD\tequivalent to '-1 FIELD -2 FIELD'\n  -o FORMAT\tobey FORMAT while constructing output line\n  -t CHAR\tuse CHAR as input and output field separator\n  -v FILENUM\tlike -a FILENUM, but suppress joined output lines\n  -1 FIELD\tjoin on this FIELD of file 1\n  -2 FIELD\tjoin on this FIELD of file 2\n  --check-order\tcheck that the input is sorted, even if all lines pair\n  --nocheck-order\tdo not check that the input is sorted\n  --header\ttreat the first line in each file as field headers\n  --help\t\tdisplay this help and exit\n  --version\toutput version information and exit\n";

fn parse_format(spec: &str) -> std::result::Result<Vec<OutField>, String> {
    spec.split([',', ' ', '\t'])
        .filter(|s| !s.is_empty())
        .map(|item| {
            if item == "0" {
                return Ok(OutField::Key);
            }
            let bad = || format!("join: invalid field specifier: '{item}'\n");
            let (file, field) = item.split_once('.').ok_or_else(bad)?;
            let file: usize = file.parse().map_err(|_| bad())?;
            let field: usize = field.parse().map_err(|_| bad())?;
            if !(1..=2).contains(&file) || field == 0 {
                return Err(bad());
            }
            Ok(OutField::Field(file, field))
        })
        .collect()
}

fn parse_file_number(value: &str) -> std::result::Result<usize, String> {
    match value {
        "1" => Ok(1),
        "2" => Ok(2),
        _ => Err(format!("join: invalid file number: '{value}'\n")),
    }
}

#[async_trait]
impl Builtin for Join {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(ctx.args, USAGE, Some("join (bashkit) 0.1")) {
            return Ok(r);
        }
        let mut opts = JoinOptions {
            field1: 1,
            field2: 1,
            separator: None,
            unpaired: [false; 2],
            only_unpaired: false,
            empty: None,
            format: None,
            auto_format: false,
            ignore_case: false,
            header: false,
            check_order: None,
        };

        let mut files: Vec<&str> = Vec::new();
        let mut p = super::arg_parser::ArgParser::new(ctx.args);
        macro_rules! try_opt {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(message) => return Ok(ExecResult::err(message, 1)),
                }
            };
        }

        while !p.is_done() {
            if let Some(val) = p.flag_value_opt("-1") {
                opts.field1 = try_opt!(parse_field_number("-1", val));
            } else if let Some(val) = p.flag_value_opt("-2") {
                opts.field2 = try_opt!(parse_field_number("-2", val));
            } else if let Some(val) = p.flag_value_opt("-j") {
                let f = try_opt!(parse_field_number("-j", val));
                opts.field1 = f;
                opts.field2 = f;
            } else if let Some(val) = p.flag_value_opt("-t") {
                let c = val.chars().next().unwrap_or('\n');
                opts.separator = Some(c.to_string().into_bytes());
            } else if let Some(val) = p.flag_value_opt("-a") {
                let n = try_opt!(parse_file_number(val));
                opts.unpaired[n - 1] = true;
            } else if let Some(val) = p.flag_value_opt("-v") {
                let n = try_opt!(parse_file_number(val));
                opts.unpaired[n - 1] = true;
                opts.only_unpaired = true;
            } else if let Some(val) = p.flag_value_opt("-e") {
                opts.empty = Some(val.to_string());
            } else if let Some(val) = p.flag_value_opt("-o") {
                if val == "auto" {
                    opts.auto_format = true;
                } else {
                    let mut items = try_opt!(parse_format(val));
                    opts.format.get_or_insert_with(Vec::new).append(&mut items);
                }
            } else if matches!(p.current(), Some("-i" | "--ignore-case")) {
                opts.ignore_case = true;
                p.advance();
            } else if p.current() == Some("--header") {
                opts.header = true;
                p.advance();
            } else if matches!(p.current(), Some("--nocheck-order" | "--check-order")) {
                opts.check_order = Some(p.current() == Some("--check-order"));
                p.advance();
            } else if p.is_flag() && p.current() != Some("--") {
                // Reject unknown options instead of treating them as files.
                return Ok(super::invalid_option(
                    "join",
                    p.current().unwrap_or_default(),
                    1,
                ));
            } else if let Some(arg) = p.positional() {
                files.push(arg);
            }
        }

        if files.len() < 2 {
            return Ok(ExecResult::err("join: missing operand\n".to_string(), 1));
        }

        let budget = ctx
            .execution_budget()
            .map(|budget| {
                budget
                    .try_with(Clone::clone)
                    .map_err(|_| crate::Error::Cancelled)
            })
            .transpose()?;
        let budget = budget.as_ref();
        // An operand that cannot be read fails the command, not the script.
        for file in files.iter().filter(|f| **f != "-") {
            if let Err(e) = ctx.fs.stat(&resolve_path(ctx.cwd, file)).await {
                return Ok(ExecResult::err(
                    format!("join: {file}: {}\n", crate::error::io_error_reason(&e)),
                    1,
                ));
            }
        }
        if files[..2] == ["-", "-"] {
            return Ok(ExecResult::err(
                "join: both files cannot be standard input\n".to_string(),
                1,
            ));
        }
        let mut live = LiveLines::new(&ctx, b'\n')?;
        let stdout = live.as_ref().and_then(|_| ctx.stdout_stream());
        let mut texts = Vec::with_capacity(2);
        for file in &files[..2] {
            texts.push(if *file == "-" && live.is_some() {
                None
            } else {
                Some(read_input(&ctx, file, ctx.stdin_bytes(), budget).await?)
            });
        }
        let mut sources = texts.iter().map(|text| match text {
            Some(text) => LineSource::whole(text, b'\n'),
            None => live.take().map_or(LineSource::whole(b"", b'\n'), |lines| {
                LineSource::Live(Box::new(lines))
            }),
        });
        let none = || LineSource::whole(b"", b'\n');
        let sources = [
            sources.next().unwrap_or_else(none),
            sources.next().unwrap_or_else(none),
        ];

        let mut order = OrderCheck::new([files[0], files[1]], &opts);
        let Some(out) = join_lines(&opts, sources, &mut order, &stdout, budget).await? else {
            return Ok(super::broken_pipe());
        };
        // The lossy text view of non-UTF-8 output is admitted here as well.
        let (stdout, _storage) = match budget {
            Some(budget) => crate::StreamData::from_budgeted_bytes(out, budget)?,
            None => (out.into_parts().0.into(), Default::default()),
        };
        let mut result = ExecResult::ok(stdout);
        if order.reported.contains(&true) {
            result.exit_code = 1;
            result.stderr = order.stderr.into();
        }
        Ok(result)
    }
}

/// Where the fields of `line` are.
fn split_fields(
    line: &[u8],
    sep: Option<&[u8]>,
    budget: Option<&ExecutionBudget>,
) -> Result<BudgetedVec<Range<usize>>> {
    let mut fields = BudgetedVec::new(budget)?;
    let mut rest = Some(0);
    while let Some(start) = rest {
        let text = &line[start..];
        let end = match sep {
            Some(sep) => find(text, sep),
            None => text.iter().position(|b| matches!(b, b' ' | b'\t')),
        };
        let field = start..end.map_or(line.len(), |end| start + end);
        rest = end.map(|end| start + end + sep.map_or(1, <[u8]>::len));
        work(budget, 1 + field.len() as u64)?;
        if sep.is_some() || !field.is_empty() {
            fields.try_push(field)?;
        }
    }
    Ok(fields)
}

struct Line<'a> {
    text: Cow<'a, [u8]>,
    fields: BudgetedVec<Range<usize>>,
    key: BudgetedBytes,
    /// For `text`, if it is a line of its own.
    _lease: Option<ExecutionBudgetLease>,
}

impl Line<'_> {
    /// Field `n`, counted from 1.
    fn field(&self, n: usize) -> Option<&[u8]> {
        self.fields.get(n - 1).map(|f| &self.text[f.clone()])
    }

    fn fields(&self) -> impl Iterator<Item = &[u8]> {
        self.fields.iter().map(|f| &self.text[f.clone()])
    }
}

/// One of the two inputs.
struct Side<'a> {
    source: LineSource<'a>,
    /// The join field, counted from 1.
    field: usize,
    line: Option<Line<'a>>,
    /// Which line `line` is, from 1.
    number: usize,
}

impl<'a> Side<'a> {
    async fn new(
        source: LineSource<'a>,
        field: usize,
        opts: &JoinOptions,
        budget: Option<&ExecutionBudget>,
    ) -> Result<Self> {
        let mut side = Self {
            source,
            field,
            line: None,
            number: 0,
        };
        side.next(opts, budget).await?;
        Ok(side)
    }

    /// Read a line; returns the one before it.
    async fn next(
        &mut self,
        opts: &JoinOptions,
        budget: Option<&ExecutionBudget>,
    ) -> Result<Option<Line<'a>>> {
        let line = match self.source.next().await? {
            Some(text) => {
                self.number += 1;
                Some(parse_line(text, self.field, opts, budget)?)
            }
            None => None,
        };
        Ok(std::mem::replace(&mut self.line, line))
    }

    fn starts_with_key(&self, key: &[u8], budget: Option<&ExecutionBudget>) -> Result<bool> {
        let Some(line) = &self.line else {
            return Ok(false);
        };
        work(budget, 1 + key.len().min(line.key.len()) as u64)?;
        Ok(*line.key == *key)
    }
}

fn work(budget: Option<&ExecutionBudget>, units: u64) -> Result<()> {
    if let Some(budget) = budget {
        budget.consume_work(units)?;
    }
    Ok(())
}

fn parse_line<'a>(
    text: Cow<'a, [u8]>,
    field: usize,
    opts: &JoinOptions,
    budget: Option<&ExecutionBudget>,
) -> Result<Line<'a>> {
    work(budget, 1)?;
    let _lease = match (&text, budget) {
        (Cow::Owned(text), Some(budget)) => Some(budget.lease_bytes(text.capacity())?),
        _ => None,
    };
    let fields = split_fields(&text, opts.separator.as_deref(), budget)?;
    let source = fields
        .get(field - 1)
        .map(|f| &text[f.clone()])
        .unwrap_or_default();
    let mut key = BudgetedBytes::new(budget)?;
    if opts.ignore_case {
        // Preserve contextual Unicode lowercasing (for example final sigma).
        // Unicode mapping expands by at most 3x; reserve another 2x for
        // String's geometric growth and its minimum allocation capacity.
        work(budget, 1 + source.len() as u64)?;
        let capacity = source
            .len()
            .checked_mul(6)
            .ok_or_else(|| crate::LimitExceeded::Memory("join: key size overflow".into()))?
            .max(32);
        let _lower_lease = budget.map(|b| b.lease_bytes(capacity)).transpose()?;
        key.try_extend_from_slice(&super::byte_text::to_lowercase(source))?;
    } else {
        key.try_extend_from_slice(source)?;
    }
    Ok(Line {
        text,
        fields,
        key,
        _lease,
    })
}

// THREAT[TM-DOS-138]: admit every output append and poll synchronous join work.
/// `None` once nobody reads `stdout`. Returns what is not printed there.
async fn join_lines(
    opts: &JoinOptions,
    [source1, source2]: [LineSource<'_>; 2],
    order: &mut OrderCheck<'_>,
    stdout: &Option<StdoutStream>,
    budget: Option<&ExecutionBudget>,
) -> Result<Option<BudgetedBytes>> {
    let mut one = Side::new(source1, opts.field1, opts, budget).await?;
    let mut two = Side::new(source2, opts.field2, opts, budget).await?;
    let out_sep = opts.separator.as_deref().unwrap_or(b" ");
    let fields = [opts.field1, opts.field2];
    // `-o auto`: the join field, then every other field of each file's first line.
    let mut auto_format = BudgetedVec::new(budget)?;
    if opts.format.is_none() && opts.auto_format {
        auto_format.try_push(OutField::Key)?;
        for (n, first) in [&one.line, &two.line].into_iter().enumerate() {
            let count = first.as_ref().map_or(0, |l| l.fields.len());
            for m in 1..=count {
                work(budget, 1)?;
                if m != fields[n] {
                    auto_format.try_push(OutField::Field(n + 1, m))?;
                }
            }
        }
    }
    let format = opts
        .format
        .as_deref()
        .or_else(|| opts.auto_format.then_some(&*auto_format));

    let mut out = BudgetedBytes::new(budget)?;
    let emit = |out: &mut BudgetedBytes, l1: Option<&Line>, l2: Option<&Line>| -> Result<()> {
        work(budget, 1)?;
        let key = l1.or(l2).map_or(&b""[..], |l| {
            let f = if l1.is_some() { fields[0] } else { fields[1] };
            l.field(f).unwrap_or_default()
        });
        let mut first = true;
        let mut append = |part: &[u8]| -> Result<()> {
            work(budget, 1 + part.len() as u64)?;
            if !first {
                out.try_extend_from_slice(out_sep)?;
            }
            first = false;
            out.try_extend_from_slice(part)?;
            Ok(())
        };
        let empty = opts.empty.as_deref().unwrap_or("").as_bytes();
        match format {
            Some(format) => {
                for item in format {
                    append(match *item {
                        OutField::Key => key,
                        OutField::Field(n, m) => {
                            let side = if n == 1 { l1 } else { l2 };
                            side.and_then(|l| l.field(m)).unwrap_or(empty)
                        }
                    })?;
                }
            }
            None => {
                append(key)?;
                for (n, side) in [l1, l2].into_iter().enumerate() {
                    if let Some(l) = side {
                        for (i, field) in l.fields().enumerate() {
                            if i + 1 != fields[n] {
                                append(field)?;
                            }
                        }
                    }
                }
            }
        }
        out.try_push(b'\n')?;
        Ok(())
    };

    if opts.header && (one.line.is_some() || two.line.is_some()) {
        emit(&mut out, one.line.as_ref(), two.line.as_ref())?;
        one.next(opts, budget).await?;
        two.next(opts, budget).await?;
    }

    loop {
        if !print_now(&mut out, stdout, budget).await? {
            return Ok(None);
        }
        work(budget, 1)?;
        let ord = match (&one.line, &two.line) {
            (Some(a), Some(b)) => {
                work(budget, 1 + a.key.len().min(b.key.len()) as u64)?;
                (*a.key).cmp(&*b.key)
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => break,
        };
        match ord {
            std::cmp::Ordering::Less => {
                if opts.unpaired[0] {
                    emit(&mut out, one.line.as_ref(), None)?;
                    // Before the wait for the next line.
                    if !print_now(&mut out, stdout, budget).await? {
                        return Ok(None);
                    }
                }
                let before = one.next(opts, budget).await?;
                let key = before.as_ref().map_or(&b""[..], |l| &l.key);
                if !order.read(0, key, &one, opts, budget)? {
                    return Ok(Some(out));
                }
                order.unpaired |= two.line.is_some();
            }
            std::cmp::Ordering::Greater => {
                if opts.unpaired[1] {
                    emit(&mut out, None, two.line.as_ref())?;
                    if !print_now(&mut out, stdout, budget).await? {
                        return Ok(None);
                    }
                }
                let before = two.next(opts, budget).await?;
                let key = before.as_ref().map_or(&b""[..], |l| &l.key);
                if !order.read(1, key, &two, opts, budget)? {
                    return Ok(Some(out));
                }
                order.unpaired |= one.line.is_some();
            }
            std::cmp::Ordering::Equal => {
                // All lines with this key, of both.
                let mut same = [BudgetedVec::new(budget)?, BudgetedVec::new(budget)?];
                for (n, side) in [&mut one, &mut two].into_iter().enumerate() {
                    while same[n].first().map_or(Ok(true), |l: &Line<'_>| {
                        side.starts_with_key(&l.key, budget)
                    })? {
                        let Some(line) = side.next(opts, budget).await? else {
                            break;
                        };
                        if !order.read(n, &line.key, side, opts, budget)? {
                            return Ok(Some(out));
                        }
                        same[n].try_push(line)?;
                    }
                }
                if !opts.only_unpaired {
                    for a in same[0].iter() {
                        for b in same[1].iter() {
                            emit(&mut out, Some(a), Some(b))?;
                        }
                    }
                }
            }
        }
    }
    if order.reported.contains(&true) {
        order
            .stderr
            .push_str("join: input is not in sorted order\n");
    }
    Ok(Some(out))
}

/// Print `out` if stdout takes it before the command ends. False once nobody
/// reads.
async fn print_now(
    out: &mut BudgetedBytes,
    stdout: &Option<StdoutStream>,
    budget: Option<&ExecutionBudget>,
) -> Result<bool> {
    let Some(stdout) = stdout else {
        return Ok(true);
    };
    let text = std::mem::replace(out, BudgetedBytes::new(budget)?);
    stdout.write(&text).await
}

fn parse_field_number(option: &str, value: &str) -> std::result::Result<usize, String> {
    let field = value.parse().unwrap_or(1);
    if field == 0 {
        return Err(format!("join: invalid field number for {}: 0\n", option));
    }
    Ok(field)
}

async fn read_input(
    ctx: &Context<'_>,
    file: &str,
    stdin: Option<&[u8]>,
    budget: Option<&ExecutionBudget>,
) -> Result<BudgetedBytes> {
    let mut text = BudgetedBytes::new(budget)?;
    if file == "-" {
        let stdin = stdin.unwrap_or_default();
        work(budget, 1 + stdin.len() as u64)?;
        text.try_extend_from_slice(stdin)?;
    } else {
        let path = resolve_path(ctx.cwd, file);
        let size = usize::try_from(ctx.fs.stat(&path).await?.size)
            .map_err(|_| crate::LimitExceeded::Memory("join: input size overflow".into()))?;
        ctx.consume_budget_input(size)?;
        let _read_lease = ctx.lease_budget_bytes(size)?;
        let bytes = ctx.fs.read_file(&path).await?;
        ctx.consume_budget_input(bytes.len().saturating_sub(size))?;
        let _extra_lease = ctx.lease_budget_bytes(bytes.capacity().saturating_sub(size))?;
        work(budget, 1 + bytes.len() as u64)?;
        text.try_extend_from_slice(&bytes)?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FileSystem, InMemoryFs};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn joined(
        opts: &JoinOptions,
        a: &[u8],
        b: &[u8],
        budget: Option<&ExecutionBudget>,
    ) -> Result<BudgetedBytes> {
        let sources = [a, b].map(|text| LineSource::whole(text, b'\n'));
        let mut order = OrderCheck::new(["a", "b"], opts);
        // Input that is all there never waits.
        let out = futures_util::FutureExt::now_or_never(join_lines(
            opts, sources, &mut order, &None, budget,
        ));
        Ok(out.expect("no wait")?.expect("a reader"))
    }

    fn options() -> JoinOptions {
        JoinOptions {
            field1: 1,
            field2: 1,
            separator: None,
            unpaired: [false; 2],
            only_unpaired: false,
            empty: None,
            format: None,
            auto_format: false,
            ignore_case: false,
            header: false,
            check_order: None,
        }
    }

    #[test]
    fn ordinary_join_output_growth_requires_admission() {
        // Parsed storage fits; the final output capacity growth does not.
        let parsed = 4 * std::mem::size_of::<Line>() + 8 * std::mem::size_of::<&str>() + 4;
        let budget = ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_live_intermediate_bytes((parsed + 23) as u64),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let error = joined(&options(), b"a 1\na 2\n", b"a x\na y\n", Some(&budget)).unwrap_err();
        assert!(error.to_string().contains("live intermediate"), "{error}");
    }

    #[test]
    fn ordinary_join_preserves_contextual_unicode_lowercasing() {
        let mut opts = options();
        opts.ignore_case = true;
        let out = joined(&opts, "ΟΣ 1\n".as_bytes(), "ος x\n".as_bytes(), None).unwrap();
        assert_eq!(&*out, "ΟΣ 1 x\n".as_bytes());
    }

    #[test]
    fn ordinary_join_emissions_consume_work() {
        let budget = ExecutionBudget::new(
            &crate::ExecutionLimits::new().max_work_units(40),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let error = joined(&options(), b"a 1\na 2\n", b"a x\na y\n", Some(&budget)).unwrap_err();
        assert!(error.to_string().contains("work units"), "{error}");
    }

    #[test]
    fn ordinary_join_polls_cancelled_and_expired_budgets() {
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let budget = ExecutionBudget::new(&crate::ExecutionLimits::new(), cancelled.clone());
        cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        let error = joined(&options(), b"a 1\n", b"a x\n", Some(&budget)).unwrap_err();
        assert!(error.to_string().contains("cancel"), "{error}");
        let budget = ExecutionBudget::new(
            &crate::ExecutionLimits::new().timeout(std::time::Duration::ZERO),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
        let error = joined(&options(), b"a 1\n", b"a x\n", Some(&budget)).unwrap_err();
        assert!(matches!(
            error,
            crate::Error::ResourceLimit(crate::LimitExceeded::Timeout(_))
        ));
    }

    async fn run_join(args: &[&str], fs: Arc<dyn FileSystem>) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/");
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };
        Join.execute(ctx).await.expect("join failed")
    }

    #[tokio::test]
    async fn test_join_basic() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"a 1\nb 2\nc 3")
            .await
            .unwrap();
        fs.write_file(Path::new("/f2"), b"a x\nb y\nc z")
            .await
            .unwrap();
        let result = run_join(&["/f1", "/f2"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("a 1 x"));
        assert!(result.stdout.contains("b 2 y"));
        assert!(result.stdout.contains("c 3 z"));
    }

    #[tokio::test]
    async fn test_join_custom_field() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"x a\ny b").await.unwrap();
        fs.write_file(Path::new("/f2"), b"a 1\nb 2").await.unwrap();
        let result = run_join(&["-1", "2", "/f1", "/f2"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("a x 1"));
    }

    #[tokio::test]
    async fn test_join_custom_separator() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"a:1\nb:2").await.unwrap();
        fs.write_file(Path::new("/f2"), b"a:x\nb:y").await.unwrap();
        let result = run_join(&["-t", ":", "/f1", "/f2"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("a:1:x"));
    }

    #[tokio::test]
    async fn test_join_missing_operand() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_join(&["/f1"], fs).await;
        assert_eq!(result.exit_code, 1);
    }

    #[tokio::test]
    async fn test_join_unpairable() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"a 1\nb 2\nc 3")
            .await
            .unwrap();
        fs.write_file(Path::new("/f2"), b"a x\nc z").await.unwrap();
        let result = run_join(&["-a", "1", "/f1", "/f2"], fs).await;
        assert_eq!(result.exit_code, 0);
        // "b 2" should appear as unpairable from file1
        assert!(result.stdout.contains("b 2"));
    }

    #[tokio::test]
    async fn test_join_rejects_zero_file1_field() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"a 1").await.unwrap();
        fs.write_file(Path::new("/f2"), b"a x").await.unwrap();

        let result = run_join(&["-1", "0", "/f1", "/f2"], fs).await;

        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid field number"));
    }

    #[tokio::test]
    async fn test_join_rejects_zero_file2_field() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f1"), b"a 1").await.unwrap();
        fs.write_file(Path::new("/f2"), b"a x").await.unwrap();

        let result = run_join(&["-2", "0", "/f1", "/f2"], fs).await;

        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid field number"));
    }

    #[tokio::test]
    async fn test_join_rejects_unknown_option() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_join(&["-Q", "/f1", "/f2"], fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }
}
