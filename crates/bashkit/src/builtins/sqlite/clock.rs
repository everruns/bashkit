//! SQL time functions on the sandbox's clock and time zone.
//!
//! THREAT[TM-INF-018]: turso reads the host's clock for `'now'` and
//! `CURRENT_TIMESTAMP`, and the host's time zone for `localtime` and `utc`.
//! Neither has an option, so [`SandboxDialect`] takes the functions over:
//!
//! - `date()`, `strftime()` and the others run here. The clock and the zone in
//!   their arguments are replaced by a constant time and a constant offset, and
//!   a private connection computes the rest, so the arithmetic stays turso's.
//! - `CURRENT_TIMESTAMP`, `CURRENT_DATE` and `CURRENT_TIME` are compiled to
//!   constants without asking the dialect, so they are replaced in the SQL text
//!   by a call of the same length (byte offsets must not move).
//! - Views, triggers and indexes that are already in a database file are parsed
//!   by turso itself, out of reach. [`SandboxDialect::check_stored_sql`] refuses
//!   such a file when the host hides its clock.
//!
//! Like in SQLite, `'now'` does not change while a statement runs, and
//! `localtime` follows `TZ`.

use std::collections::HashMap;
use std::num::NonZero;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Datelike, Utc};
use turso_core::schema::{BTreeTable, Schema};
use turso_core::{
    Connection, Database, Dialect, Func, LimboError, MemoryIO, Result, SqliteDialect, Statement,
    Value, WalkControl, walk_expr_mut,
};
use turso_parser::ast::{
    AlterTableBody, As, Cmd, ColumnConstraint, ColumnDefinition, CreateTableBody, Expr, Name,
    OneSelect, QualifiedName, ResultColumn, Select, Stmt,
};

use crate::builtins::Date;
use crate::time_compat::WallClock;

const TIME_FUNCTIONS: [&str; 7] = [
    "date",
    "time",
    "datetime",
    "julianday",
    "unixepoch",
    "strftime",
    "timediff",
];

/// Keywords for the current time, and calls that mean the same.
const TIME_KEYWORDS: [(&str, &str); 3] = [
    ("CURRENT_TIMESTAMP", "(datetime())"),
    ("CURRENT_DATE", "(date())"),
    ("CURRENT_TIME", "(time())"),
];

/// Statements that name a column like a keyword are tried word by word. More
/// words than this in one such statement are an error.
const MAX_KEYWORDS_TRIED: usize = 64;

/// The clock and zone of the running statement.
struct Moment {
    clock: WallClock,
    tz: Option<String>,
    now: DateTime<Utc>,
}

/// [`SqliteDialect`] with the sandbox's time.
pub(super) struct SandboxDialect {
    moment: Mutex<Moment>,
    calculator: Mutex<Option<Calculator>>,
}

impl SandboxDialect {
    pub(super) fn new(clock: WallClock, tz: Option<String>) -> Self {
        Self {
            moment: Mutex::new(Moment {
                now: clock.now(),
                clock,
                tz,
            }),
            calculator: Mutex::new(None),
        }
    }

    fn moment(&self) -> MutexGuard<'_, Moment> {
        self.moment.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adopt the zone of the command that uses a cached connection.
    pub(super) fn set_time_zone(&self, tz: Option<String>) {
        self.moment().tz = tz;
    }

    /// Take the time that `'now'` stands for until the next call.
    pub(super) fn start_statement(&self) {
        let mut moment = self.moment();
        moment.now = moment.clock.now();
    }

    /// Refuse a database file whose views, triggers or indexes would show the
    /// host's clock although the host hides it.
    pub(super) fn check_stored_sql(&self, conn: &Arc<Connection>) -> Result<()> {
        if !self.moment().clock.is_virtual() {
            return Ok(());
        }
        let rows = conn
            .prepare("SELECT type, name, sql FROM sqlite_schema WHERE type <> 'table'")?
            .run_collect_rows()?;
        for row in rows {
            if let [kind, name, Value::Text(sql)] = row.as_slice()
                && !time_keywords(sql.as_str()).is_empty()
            {
                return Err(LimboError::ParseError(format!(
                    "{kind} {name} uses CURRENT_TIMESTAMP, CURRENT_DATE or CURRENT_TIME, \
                     which the sandbox clock does not support there; use datetime('now')"
                )));
            }
        }
        Ok(())
    }

    fn calculate(&self, name: &str, args: &[Value]) -> Result<Value> {
        let mut slot = self.calculator.lock().unwrap_or_else(|e| e.into_inner());
        let calculator = match &mut *slot {
            Some(calculator) => calculator,
            None => slot.insert(Calculator::open()?),
        };
        calculator.call(name, args)
    }

    /// `args` with a constant time value at `at` and without zone modifiers
    /// after it. `None` when SQLite's answer is NULL.
    fn resolve_time(&self, args: &[Value], at: usize) -> Result<Option<Vec<Value>>> {
        let (now, tz) = {
            let moment = self.moment();
            (moment.now, moment.tz.clone())
        };
        let mut done: Vec<Value> = args[..at.min(args.len())].iter().map(readable).collect();
        let time = args.get(at).map_or_else(|| text("now"), readable);
        let mut is_utc = has_zone(&time);
        let mut is_local = false;
        if is_word(&time, &["now", "subsec", "subsecond"]) {
            is_utc = true;
            done.push(iso(now));
            if !is_word(&time, &["now"]) {
                done.push(time);
            }
        } else {
            done.push(time);
        }
        for modifier in args.iter().skip(at + 1).map(readable) {
            let to_local = is_word(&modifier, &["localtime"]);
            if !to_local && !is_word(&modifier, &["utc"]) {
                done.push(modifier);
                continue;
            }
            if (to_local && is_local) || (!to_local && is_utc) {
                done.push(text("+0 seconds"));
                continue;
            }
            let mut seconds = vec![text("%s")];
            seconds.extend_from_slice(&done[at..]);
            let Value::Text(seconds) = self.calculate("strftime", &seconds)? else {
                return Ok(None);
            };
            let Ok(seconds) = seconds.as_str().parse::<i64>() else {
                return Ok(None);
            };
            let offset = Date::zone_offset(tz.as_ref(), seconds, !to_local)
                .map_err(LimboError::ParseError)?;
            let offset = if to_local { offset } else { -offset };
            done.push(text(&format!("{offset:+} seconds")));
            is_local = to_local;
            is_utc = !to_local;
        }
        Ok(Some(done))
    }
}

/// Runs the time functions on arguments that name no clock and no zone.
struct Calculator {
    conn: Arc<Connection>,
    /// One per function and number of arguments.
    statements: HashMap<(String, usize), Statement>,
}

impl Calculator {
    fn open() -> Result<Self> {
        let db = Database::open_file(
            Arc::new(MemoryIO::new()),
            ":memory:",
            Arc::new(SqliteDialect),
        )?;
        Ok(Self {
            conn: db.connect()?,
            statements: HashMap::new(),
        })
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Result<Value> {
        let key = (name.to_string(), args.len());
        if !self.statements.contains_key(&key) {
            let parameters = vec!["?"; args.len()].join(",");
            let statement = self.conn.prepare(format!("SELECT {name}({parameters})"))?;
            self.statements.insert(key.clone(), statement);
        }
        let Some(statement) = self.statements.get_mut(&key) else {
            return Ok(Value::Null);
        };
        for (index, arg) in (1..).filter_map(NonZero::new).zip(args) {
            statement.bind_at(index, arg.clone())?;
        }
        let rows = statement.run_collect_rows();
        statement.reset()?;
        Ok(rows?
            .into_iter()
            .next()
            .and_then(|row| row.into_iter().next())
            .unwrap_or(Value::Null))
    }
}

fn text(value: &str) -> Value {
    Value::from_text(value.to_string())
}

/// Turso reads a blob argument as text, so `x'6e6f77'` is `'now'` as well.
fn readable(value: &Value) -> Value {
    match value {
        Value::Blob(bytes) => match std::str::from_utf8(bytes) {
            Ok(decoded) => text(decoded),
            Err(_) => Value::Null,
        },
        other => other.clone(),
    }
}

fn is_word(value: &Value, words: &[&str]) -> bool {
    matches!(value, Value::Text(value)
        if words.iter().any(|word| value.as_str().trim().eq_ignore_ascii_case(word)))
}

/// Whether a time string says its distance from UTC (`...Z`, `...+02:00`).
fn has_zone(value: &Value) -> bool {
    let Value::Text(value) = value else {
        return false;
    };
    let value = value.as_str().trim_end().as_bytes();
    match value {
        [.., b'Z' | b'z'] => true,
        [before @ .., b'+' | b'-', _, _, b':', _, _] => before.contains(&b':'),
        _ => false,
    }
}

fn iso(now: DateTime<Utc>) -> Value {
    // SQLite's range. A clock outside of it gives NULL.
    if !(0..=9999).contains(&now.year()) {
        return Value::Null;
    }
    text(&now.format("%Y-%m-%d %H:%M:%S%.3fZ").to_string())
}

/// Where `sql` holds a time keyword that may be an expression: not in quotes or
/// comments, and not after `.` or `AS`, where it is a name.
fn time_keywords(sql: &str) -> Vec<(usize, usize)> {
    let bytes = sql.as_bytes();
    let is_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let mut found = Vec::new();
    let mut names_next = false;
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        match bytes[at] {
            quote @ (b'\'' | b'"' | b'`' | b'[') => {
                let end = if quote == b'[' { b']' } else { quote };
                at += 1;
                while at < bytes.len() && bytes[at] != end {
                    at += 1;
                }
                at += 1;
                names_next = false;
            }
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = sql.as_bytes()[at + 2..]
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map_or(bytes.len(), |end| at + 2 + end + 2);
            }
            b if is_name(b) => {
                while at < bytes.len() && is_name(bytes[at]) {
                    at += 1;
                }
                let word = &bytes[start..at];
                let keyword = TIME_KEYWORDS
                    .iter()
                    .position(|(keyword, _)| word.eq_ignore_ascii_case(keyword.as_bytes()));
                if let Some(keyword) = keyword
                    && !names_next
                {
                    found.push((start, keyword));
                }
                names_next = word.eq_ignore_ascii_case(b"as");
            }
            b if b.is_ascii_whitespace() => at += 1,
            b => {
                at += 1;
                names_next = b == b'.';
            }
        }
    }
    found
}

/// `sql` with the keywords at `places` replaced, at the same length.
fn with_calls(sql: &str, places: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut copied = 0;
    for &(start, keyword) in places {
        let (word, call) = TIME_KEYWORDS[keyword];
        out.push_str(&sql[copied..start]);
        out.push_str(&format!("{call:<width$}", width = word.len()));
        copied = start + word.len();
    }
    out.push_str(&sql[copied..]);
    out
}

/// Parse `sql` with `parse`, which gets the text without time keywords.
fn parse_without_keywords<T>(sql: &str, parse: impl Fn(&str) -> Result<T>) -> Result<T> {
    let places = time_keywords(sql);
    if places.is_empty() {
        return parse(sql);
    }
    let all = parse(&with_calls(sql, &places));
    if all.is_ok() || parse(sql).is_err() {
        return all;
    }
    // One of them is a name: `CREATE TABLE t(current_date)`. A place that takes
    // a name takes no call.
    if places.len() > MAX_KEYWORDS_TRIED {
        return all;
    }
    let calls: Vec<_> = places
        .into_iter()
        .filter(|place| parse(&with_calls(sql, &[*place])).is_ok())
        .collect();
    parse(&with_calls(sql, &calls))
}

fn select_columns(select: &mut Select) -> &mut [ResultColumn] {
    match &mut select.body.select {
        OneSelect::Select { columns, .. } => columns,
        OneSelect::Values(_) => &mut [],
    }
}

/// Give the columns of `parsed` the names that `original` gives them.
fn keep_column_names(parsed: &mut Cmd, original: &str) {
    let (Cmd::Stmt(parsed) | Cmd::Explain(parsed)) = parsed else {
        return;
    };
    let Ok((Some(Cmd::Stmt(mut original) | Cmd::Explain(mut original)), _)) =
        SqliteDialect.parse(original)
    else {
        return;
    };
    let ((Stmt::Select(select), Stmt::Select(named))
    | (Stmt::CreateView { select, .. }, Stmt::CreateView { select: named, .. })) =
        (&mut *parsed, &mut original)
    else {
        return;
    };
    for (column, named) in select_columns(select).iter_mut().zip(select_columns(named)) {
        if let (ResultColumn::Expr(call, alias), ResultColumn::Expr(expr, written)) =
            (column, named)
            && matches!(alias, None | Some(As::ImplicitColumnName(_)))
            && call != expr
        {
            let name = match written.take() {
                Some(As::ImplicitColumnName(name)) => name,
                _ => Name::exact(expr.to_string()),
            };
            *alias = Some(As::As(name));
        }
    }
}

/// Whether evaluating `expr` twice can give two answers because of the clock or
/// the zone.
fn depends_on_time(expr: &mut Expr) -> Result<bool> {
    let mut found = false;
    walk_expr_mut(expr, &mut |expr| {
        if let Expr::FunctionCall { name, args, .. } = expr {
            let name = name.as_str().to_ascii_lowercase();
            let at = usize::from(name == "strftime");
            found |= TIME_FUNCTIONS.contains(&name.as_str())
                && (args.len() <= at
                    || args.iter().any(|arg| {
                        matches!(&**arg, Expr::Literal(turso_parser::ast::Literal::String(word))
                            if ["now", "localtime", "utc", "subsec", "subsecond"]
                                .iter()
                                .any(|w| word.trim_matches('\'').eq_ignore_ascii_case(w)))
                    }));
        }
        Ok(WalkControl::Continue)
    })?;
    Ok(found)
}

/// Turso cannot see that a dialect function depends on the time, so the places
/// where SQLite forbids that are checked here: what an index holds, and the
/// value of a generated column.
fn reject_time_in_schema(stmt: &mut Stmt) -> Result<()> {
    fn generated(column: &mut ColumnDefinition) -> Result<bool> {
        for constraint in &mut column.constraints {
            if let ColumnConstraint::Generated { expr, .. } = &mut constraint.constraint
                && depends_on_time(expr)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    let place = match stmt {
        Stmt::CreateIndex {
            columns,
            where_clause,
            ..
        } => {
            let mut found = false;
            for expr in columns
                .iter_mut()
                .map(|column| &mut column.expr)
                .chain(where_clause)
            {
                found |= depends_on_time(expr)?;
            }
            found.then_some("an index")
        }
        Stmt::CreateTable {
            body: CreateTableBody::ColumnsAndConstraints { columns, .. },
            ..
        } => {
            let mut found = false;
            for column in columns {
                found |= generated(column)?;
            }
            found.then_some("a generated column")
        }
        Stmt::AlterTable(alter) => match &mut alter.body {
            AlterTableBody::AddColumn(column) | AlterTableBody::AlterColumn { new: column, .. } => {
                generated(column)?.then_some("a generated column")
            }
            _ => None,
        },
        _ => None,
    };
    match place {
        Some(place) => Err(LimboError::ParseError(format!(
            "non-deterministic use of a date/time function in {place}"
        ))),
        None => Ok(()),
    }
}

impl Dialect for SandboxDialect {
    /// The files are SQLite's.
    fn name(&self) -> &'static str {
        SqliteDialect.name()
    }

    fn parse(&self, sql: &str) -> Result<(Option<Cmd>, usize)> {
        let (mut cmd, used) = parse_without_keywords(sql, |sql| SqliteDialect.parse(sql))?;
        if let Some(cmd) = &mut cmd {
            if !time_keywords(&sql[..used.min(sql.len())]).is_empty() {
                keep_column_names(cmd, sql);
            }
            let (Cmd::Stmt(stmt) | Cmd::Explain(stmt) | Cmd::ExplainQueryPlan { stmt, .. }) = cmd;
            reject_time_in_schema(stmt)?;
        }
        Ok((cmd, used))
    }

    fn parse_table_sql(&self, sql: &str, root_page: i64) -> Result<BTreeTable> {
        parse_without_keywords(sql, |sql| SqliteDialect.parse_table_sql(sql, root_page))
    }

    fn parse_table_sql_ast(&self, sql: &str) -> Result<Stmt> {
        parse_without_keywords(sql, |sql| SqliteDialect.parse_table_sql_ast(sql))
    }

    fn table_sql_for_replay(&self, sql: &str) -> Result<String> {
        SqliteDialect.table_sql_for_replay(sql)
    }

    /// The keywords are stored, and shown by `.schema`, as they were written.
    fn format_table_sql(
        &self,
        input: &str,
        tbl_name: &QualifiedName,
        body: &CreateTableBody,
    ) -> Result<String> {
        let mut sql = SqliteDialect.format_table_sql(input, tbl_name, body)?;
        if !time_keywords(input).is_empty() {
            for (keyword, call) in TIME_KEYWORDS {
                sql = sql.replace(call, keyword);
                sql = sql.replace(&call.replace("()", " ()"), keyword);
            }
        }
        Ok(sql)
    }

    fn register_catalog(&self, schema: &mut Schema, enable_custom_types: bool) -> Result<()> {
        SqliteDialect.register_catalog(schema, enable_custom_types)
    }

    fn resolve_function(&self, name: &str, arg_count: usize) -> Result<Option<Func>> {
        // Asked first, for its errors on a wrong number of arguments.
        let builtin = SqliteDialect.resolve_function(name, arg_count)?;
        let name = name.to_ascii_lowercase();
        Ok(if TIME_FUNCTIONS.contains(&name.as_str()) {
            Some(Func::Dialect(name))
        } else {
            builtin
        })
    }

    fn exec_scalar_function(
        &self,
        _conn: &Connection,
        name: &str,
        args: &[Value],
    ) -> Result<Value> {
        let args = match name {
            "timediff" => {
                let mut both = Vec::with_capacity(2);
                for arg in args {
                    let Some(time) = self.resolve_time(std::slice::from_ref(arg), 0)? else {
                        return Ok(Value::Null);
                    };
                    both.extend(time.into_iter().take(1));
                }
                both
            }
            "strftime" if args.is_empty() => return Ok(Value::Null),
            _ => match self.resolve_time(args, usize::from(name == "strftime"))? {
                Some(args) => args,
                None => return Ok(Value::Null),
            },
        };
        self.calculate(name, &args)
    }
}
