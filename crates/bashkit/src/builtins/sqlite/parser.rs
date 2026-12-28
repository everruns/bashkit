//! SQL / dot-command splitter.
//!
//! We accept either a single `;`-separated SQL batch or a sequence of
//! dot-commands (lines starting with `.`). The two cannot mix on a single
//! line — a dot-command must be on its own line. Inside a SQL statement
//! we honour string literals and comments so that `;` inside a `'...'`
//! string is not treated as a terminator.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stmt {
    /// A SQL statement (without trailing `;`). May be empty if the caller
    /// trims and skips empties.
    Sql(String),
    /// A dot-command including its leading `.`, with whitespace-trimmed args.
    Dot(String),
}

/// Split a script into a list of statements. Dot-commands and SQL can be
/// interleaved at line granularity; SQL spans multiple lines until a `;`
/// terminator outside of strings/comments.
pub(super) fn split(script: &str) -> Vec<Stmt> {
    let mut out = Vec::new();
    let mut buf = String::new();
    // We iterate line by line but operate character-by-character within
    // SQL accumulation so that `;` inside literals is honoured.
    for raw_line in script.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if buf.is_empty() && trimmed.starts_with('.') {
            // Dot-command — entire trimmed line, ignoring trailing `;`.
            let dot = trimmed.trim_end().trim_end_matches(';').trim().to_string();
            if !dot.is_empty() && dot != "." {
                out.push(Stmt::Dot(dot));
            }
            continue;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
        // Walk current accumulated buffer to find unquoted `;` terminators.
        flush_terminated(&mut buf, &mut out);
    }
    let leftover = buf.trim();
    if !leftover.is_empty() {
        out.push(Stmt::Sql(leftover.to_string()));
    }
    out
}

fn flush_terminated(buf: &mut String, out: &mut Vec<Stmt>) {
    loop {
        let Some(end) = find_unquoted_semicolon(buf) else {
            return;
        };
        let stmt: String = buf.drain(..=end).collect();
        // strip trailing `;` and whitespace
        let trimmed = stmt.trim_end_matches(';').trim().to_string();
        if !trimmed.is_empty() {
            out.push(Stmt::Sql(trimmed));
        }
    }
}

/// Where in a statement the scan is. A `CREATE TRIGGER` holds statements with
/// their own `;` and ends at `; END;`, the rule of `sqlite3_complete`.
#[derive(Clone, Copy, PartialEq)]
enum Position {
    Start,
    /// After `CREATE`, also with `TEMP`.
    Create,
    Plain,
    Trigger,
    /// In a trigger, right after a `;`.
    TriggerStatementEnd,
    /// In a trigger, after `; END`.
    TriggerEnd,
}

/// Find the `;` that ends the first statement: outside of string literals and
/// comments, and not inside a trigger. Returns its byte index, or `None`.
fn find_unquoted_semicolon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut at = Position::Start;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b if is_word(b) => {
                let start = i;
                while i < bytes.len() && is_word(bytes[i]) {
                    i += 1;
                }
                let is = |word: &str| bytes[start..i].eq_ignore_ascii_case(word.as_bytes());
                at = match at {
                    Position::Start if is("create") => Position::Create,
                    Position::Start if is("explain") => Position::Start,
                    Position::Create if is("temp") || is("temporary") => Position::Create,
                    Position::Create if is("trigger") => Position::Trigger,
                    Position::Start | Position::Create | Position::Plain => Position::Plain,
                    Position::TriggerStatementEnd if is("end") => Position::TriggerEnd,
                    _ => Position::Trigger,
                };
            }
            quote @ (b'\'' | b'"' | b'`' | b'[') => {
                i = if quote == b'[' {
                    let end = bytes[i..].iter().position(|b| *b == b']');
                    end.map_or(bytes.len(), |end| i + end + 1)
                } else {
                    skip_quoted(bytes, i, quote)
                };
                if at == Position::TriggerEnd || at == Position::TriggerStatementEnd {
                    at = Position::Trigger;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                // line comment to end of line
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                // block comment
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => match at {
                Position::Trigger | Position::TriggerStatementEnd => {
                    at = Position::TriggerStatementEnd;
                    i += 1;
                }
                _ => return Some(i),
            },
            _ => {
                if !b.is_ascii_whitespace() && at == Position::TriggerStatementEnd {
                    at = Position::Trigger;
                }
                i += 1;
            }
        }
    }
    None
}

fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            // SQL doubles the quote to escape: ''
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Tokenise a dot-command into `(name, args)`.
/// Quoting: a single argument may be wrapped in `'...'` or `"..."`; otherwise
/// whitespace separates arguments.
pub(super) fn tokenize_dot(line: &str) -> (String, Vec<String>) {
    let line = line.strip_prefix('.').unwrap_or(line).trim();
    let mut name = String::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            break;
        }
        name.push(c);
        chars.next();
    }
    let rest: String = chars.collect();
    let args = split_args(rest.trim());
    (name, args)
}

/// Strip leading whitespace + line/block comments from a SQL statement so
/// the keyword sniffer below can see the actual first token. Returns a slice
/// pointing into the original input.
pub(super) fn strip_leading_noise(sql: &str) -> &str {
    let bytes = sql.as_bytes();
    let mut i = 0;
    loop {
        // SQLite accepts one UTF-8 BOM before the first token; strip it so
        // policy checks see the same leading keyword as the engine.
        if i == 0 && bytes.starts_with(b"\xEF\xBB\xBF") {
            i = 3;
            continue;
        }
        // ASCII whitespace (including vertical tab 0x0b, which SQLite treats as whitespace)
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == 0x0b) {
            i += 1;
        }
        // Line comment
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        break;
    }
    &sql[i..]
}

/// Return the leading SQL keyword (uppercased ASCII) of `sql`, or `None`
/// when the statement starts with no identifier (e.g. only whitespace).
///
/// This is a lightweight tokeniser used for *policy decisions only* — we
/// reject `ATTACH`/`DETACH` and inspect `PRAGMA`/`CREATE TRIGGER` etc.
/// Real SQL parsing is delegated to turso.
pub(super) fn leading_keyword(sql: &str) -> Option<String> {
    let s = strip_leading_noise(sql);
    let bytes = s.as_bytes();
    let end = bytes
        .iter()
        .position(|b| !b.is_ascii_alphabetic() && *b != b'_')
        .unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    Some(s[..end].to_ascii_uppercase())
}

/// Return the PRAGMA name (lowercased ASCII) when `sql` is a PRAGMA
/// statement, else `None`. The name is the identifier following `PRAGMA `,
/// before any `=`, `(`, or whitespace.
pub(super) fn pragma_name(sql: &str) -> Option<String> {
    let s = strip_leading_noise(sql);
    let bytes = s.as_bytes();
    let prefix = bytes.get(..6)?;
    if bytes.len() < 7 || !prefix.eq_ignore_ascii_case(b"pragma") {
        return None;
    }
    if !starts_sql_separator(bytes, 6) {
        return None;
    }
    // Skip whitespace + optional `main.`/`temp.` schema prefix. We compare
    // the *last* identifier — `PRAGMA main.cache_size = 0` should still be
    // matched as `cache_size`.
    let mut i = skip_sql_noise(bytes, 6);
    let (name, next) = parse_identifier(s, i)?;
    let mut last = name.to_ascii_lowercase();
    i = skip_sql_noise(bytes, next);
    loop {
        if bytes.get(i) == Some(&b'.') {
            i = skip_sql_noise(bytes, i + 1);
            let (name, next) = parse_identifier(s, i)?;
            last = name.to_ascii_lowercase();
            i = skip_sql_noise(bytes, next);
            continue;
        }
        break;
    }
    Some(last)
}

/// Return the denied pragma name if `sql` references a `pragma_<name>`
/// table-valued function outside of string literals and comments
/// (e.g. `SELECT * FROM pragma_compile_options`).
pub(super) fn denied_pragma_tvf(sql: &str, denied: &[String]) -> Option<String> {
    if denied.is_empty() {
        return None;
    }
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = skip_quoted(bytes, i, b'\''),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'"' | b'`' | b'[' => {
                let close = if bytes[i] == b'[' { b']' } else { bytes[i] };
                let start = i + 1;
                let end = if close == b']' {
                    let mut j = start;
                    while j < bytes.len() && bytes[j] != b']' {
                        j += 1;
                    }
                    j
                } else {
                    skip_quoted(bytes, i, close).saturating_sub(1)
                };
                if let Some(ident) = sql.get(start..end) {
                    let lower = ident.to_ascii_lowercase();
                    if let Some(pname) = lower.strip_prefix("pragma_")
                        && denied.iter().any(|d| d == pname)
                    {
                        return Some(pname.to_string());
                    }
                }
                i = (end + 1).min(bytes.len());
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let lower = sql[start..i].to_ascii_lowercase();
                if let Some(pname) = lower.strip_prefix("pragma_")
                    && denied.iter().any(|d| d == pname)
                {
                    return Some(pname.to_string());
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn starts_sql_separator(bytes: &[u8], i: usize) -> bool {
    bytes.get(i).is_some_and(|b| b.is_ascii_whitespace())
        || (bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*'))
        || (bytes.get(i) == Some(&b'-') && bytes.get(i + 1) == Some(&b'-'))
}

fn skip_sql_noise(bytes: &[u8], mut i: usize) -> usize {
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        return i;
    }
}

fn parse_identifier(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    match bytes.get(start).copied()? {
        b'"' | b'`' => parse_quoted_identifier(s, start),
        b'[' => parse_bracket_identifier(s, start),
        b if b.is_ascii_alphanumeric() || b == b'_' => {
            let mut end = start + 1;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            Some((s[start..end].to_string(), end))
        }
        _ => None,
    }
}

fn parse_quoted_identifier(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let quote = bytes[start];
    let mut out = String::new();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if quote == b'"' && bytes.get(i + 1) == Some(&quote) {
                out.push('"');
                i += 2;
                continue;
            }
            return Some((out, i + 1));
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    None
}

fn parse_bracket_identifier(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut end = start + 1;
    while end < bytes.len() && bytes[end] != b']' {
        end += 1;
    }
    if end >= bytes.len() {
        return None;
    }
    Some((s[start + 1..end].to_string(), end + 1))
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            ' ' | '\t' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                chars.next();
            }
            '\'' | '"' => {
                let quote = c;
                chars.next();
                while let Some(&q) = chars.peek() {
                    if q == quote {
                        chars.next();
                        break;
                    }
                    cur.push(q);
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            _ => {
                cur.push(c);
                chars.next();
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_simple_semicolons() {
        let s = split("SELECT 1; SELECT 2;");
        assert_eq!(
            s,
            vec![Stmt::Sql("SELECT 1".into()), Stmt::Sql("SELECT 2".into()),]
        );
    }

    #[test]
    fn keeps_semicolon_inside_string_literal() {
        let s = split("INSERT INTO t VALUES ('a;b'); SELECT 1");
        assert_eq!(
            s,
            vec![
                Stmt::Sql("INSERT INTO t VALUES ('a;b')".into()),
                Stmt::Sql("SELECT 1".into()),
            ]
        );
    }

    #[test]
    fn a_trigger_is_one_statement() {
        for trigger in [
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE t SET b=1; DELETE FROM u; END",
            "create temp trigger g after insert on t\nbegin\n  select case 1 when 1 then 2 end;\nend",
            "/* c */ CREATE TEMPORARY TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; -- END;\n END",
            "EXPLAIN CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT ';END;'; END",
        ] {
            assert_eq!(
                split(&format!("{trigger}; SELECT 1;")),
                vec![Stmt::Sql(trigger.into()), Stmt::Sql("SELECT 1".into())]
            );
        }
        // Not triggers: `END` and the word itself mean nothing special.
        assert_eq!(
            split("BEGIN; SELECT trigger FROM t; END; SELECT 1").len(),
            4
        );
        assert_eq!(split("CREATE TABLE trigger(a); SELECT 1").len(), 2);
        // Unfinished: the engine reports it.
        assert_eq!(split("CREATE TRIGGER g BEGIN SELECT 1; SELECT 2;").len(), 1);
    }

    #[test]
    fn keeps_semicolon_inside_quoted_names() {
        assert_eq!(split("SELECT [a;b], `c;d`, \"e;f\"; SELECT 1").len(), 2);
    }

    #[test]
    fn handles_doubled_quote_escape() {
        // Bobby Tables — `'O''Brien'` is a single SQL token.
        let s = split("INSERT INTO t VALUES ('O''Brien;'); SELECT 1;");
        assert_eq!(
            s,
            vec![
                Stmt::Sql("INSERT INTO t VALUES ('O''Brien;')".into()),
                Stmt::Sql("SELECT 1".into()),
            ]
        );
    }

    #[test]
    fn ignores_semicolon_inside_line_comment() {
        let s = split("SELECT 1 -- ; in comment\n; SELECT 2;");
        assert_eq!(
            s,
            vec![
                Stmt::Sql("SELECT 1 -- ; in comment".into()),
                Stmt::Sql("SELECT 2".into()),
            ]
        );
    }

    #[test]
    fn ignores_semicolon_inside_block_comment() {
        let s = split("SELECT 1 /* ; */ + 2; SELECT 3;");
        assert_eq!(
            s,
            vec![
                Stmt::Sql("SELECT 1 /* ; */ + 2".into()),
                Stmt::Sql("SELECT 3".into()),
            ]
        );
    }

    #[test]
    fn dot_commands_separate_from_sql() {
        let s = split(".tables\nSELECT 1;\n.schema");
        assert_eq!(
            s,
            vec![
                Stmt::Dot(".tables".into()),
                Stmt::Sql("SELECT 1".into()),
                Stmt::Dot(".schema".into()),
            ]
        );
    }

    #[test]
    fn unterminated_sql_kept_as_last_stmt() {
        let s = split("SELECT 1");
        assert_eq!(s, vec![Stmt::Sql("SELECT 1".into())]);
    }

    #[test]
    fn empty_script_returns_empty() {
        assert!(split("").is_empty());
        assert!(split("   \n   ").is_empty());
        assert!(split(";;;").is_empty());
    }

    #[test]
    fn tokenize_dot_basic() {
        let (n, a) = tokenize_dot(".mode csv");
        assert_eq!(n, "mode");
        assert_eq!(a, vec!["csv".to_string()]);
    }

    #[test]
    fn tokenize_dot_quoted_arg() {
        let (n, a) = tokenize_dot(".separator '|'");
        assert_eq!(n, "separator");
        assert_eq!(a, vec!["|".to_string()]);
    }

    #[test]
    fn tokenize_dot_no_args() {
        let (n, a) = tokenize_dot(".tables");
        assert_eq!(n, "tables");
        assert!(a.is_empty());
    }

    #[test]
    fn unterminated_string_does_not_loop() {
        // A pathological input (missing closing quote) must not hang.
        let s = split("SELECT '");
        // We treat it as one unterminated SQL; the engine will reject it.
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn leading_keyword_basic() {
        assert_eq!(leading_keyword("select 1"), Some("SELECT".into()));
        assert_eq!(leading_keyword("  CREATE  TABLE t"), Some("CREATE".into()));
        assert_eq!(
            leading_keyword("  -- comment\n ATTACH 'x' AS y"),
            Some("ATTACH".into())
        );
        assert_eq!(leading_keyword("/* hi */ DETACH y"), Some("DETACH".into()));
        assert_eq!(
            leading_keyword("\u{feff}ATTACH 'x' AS y"),
            Some("ATTACH".into())
        );
    }

    #[test]
    fn leading_keyword_handles_no_keyword() {
        assert_eq!(leading_keyword(""), None);
        assert_eq!(leading_keyword("   "), None);
        assert_eq!(leading_keyword(";"), None);
    }

    #[test]
    fn pragma_name_simple() {
        assert_eq!(pragma_name("PRAGMA cache_size"), Some("cache_size".into()));
        assert_eq!(
            pragma_name("pragma  user_version=1"),
            Some("user_version".into())
        );
        assert_eq!(
            pragma_name("PRAGMA wal_checkpoint(TRUNCATE)"),
            Some("wal_checkpoint".into())
        );
    }

    #[test]
    fn pragma_name_schema_qualified() {
        assert_eq!(
            pragma_name("PRAGMA main.cache_size = -1024"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA main . cache_size = -1024"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("pragma temp.user_version"),
            Some("user_version".into())
        );
    }

    #[test]
    fn pragma_name_handles_quoted_schema_qualified_names() {
        assert_eq!(
            pragma_name("PRAGMA \"cache_size\" = -1024"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA main.\"cache_size\" = -1024"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA temp.[cache_size]"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA main.`cache_size`"),
            Some("cache_size".into())
        );
    }

    #[test]
    fn pragma_name_skips_comments() {
        assert_eq!(
            pragma_name("-- hi\n  /* */ PRAGMA cache_size"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA/**/cache_size"),
            Some("cache_size".into())
        );
        assert_eq!(
            pragma_name("PRAGMA /*x*/ cache_size"),
            Some("cache_size".into())
        );
    }

    #[test]
    fn pragma_name_returns_none_for_non_pragma() {
        assert_eq!(pragma_name("SELECT 1"), None);
        assert_eq!(pragma_name("PRAGMAcache_size"), None);
        assert_eq!(pragma_name(""), None);
        // `PRAGMA` alone (no name) is not a usable statement.
        assert_eq!(pragma_name("PRAGMA"), None);
        assert_eq!(pragma_name("PRAGMA "), None);
    }
}
