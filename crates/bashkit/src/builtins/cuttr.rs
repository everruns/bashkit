//! Cut and tr builtins - extract fields and translate characters

use crate::shared_sort::SharedSort as _;
use async_trait::async_trait;

use super::{Builtin, BuiltinHelper, Context, OperandErrors, read_operand};
use crate::error::Result;
use crate::interpreter::ExecResult;

// Keep tr set expansion bounded before stdin/output controls can apply.
const MAX_TR_EXPANDED_SET_CHARS: usize = 4096;

/// The cut builtin - remove sections from each line.
///
/// Usage: cut -d DELIM -f FIELDS [FILE...]
///        cut -b BYTES [FILE...]
///        cut -c CHARS [FILE...]
///
/// Options:
///   -d DELIM            Use DELIM instead of TAB for field delimiter
///   -f FIELDS           Select only these fields (1-indexed)
///   -b BYTES            Select only these bytes (1-indexed, same as -c for ASCII)
///   -c CHARS            Select only these characters (1-indexed)
///   -s                  Only print lines containing delimiter (with -f)
///   --complement        Complement the selection
///   --output-delimiter  Use STRING as output delimiter
pub struct Cut;

impl BuiltinHelper for Cut {
    const NAME: &'static str = "cut";
}

#[derive(PartialEq)]
enum CutMode {
    Fields,
    /// `-c`: UTF-8 characters; an invalid byte counts as one character.
    Chars,
    /// `-b`: bytes.
    Bytes,
}

/// Selection units of a line: one per UTF-8 char, one per invalid byte.
/// Input stays bytes end to end, so `cut` never rewrites a Latin-1 or
/// binary line to U+FFFD (L-STREAM-001 does not apply to cut).
fn char_units(line: &[u8]) -> Vec<&[u8]> {
    super::byte_text::units(line).collect()
}

/// Split `line` on every occurrence of `delim` (non-empty).
fn split_bytes<'a>(line: &'a [u8], delim: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + delim.len() <= line.len() {
        if &line[i..i + delim.len()] == delim {
            parts.push(&line[start..i]);
            i += delim.len();
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&line[start..]);
    parts
}

#[async_trait]
impl Builtin for Cut {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = Self::check_help(
            ctx.args,
            "Usage: cut OPTION... [FILE]...\nPrint selected parts of lines from each FILE to standard output.\n\n  -d DELIM\t\tuse DELIM instead of TAB for field delimiter\n  -f FIELDS\t\tselect only these fields\n  -b BYTES\t\tselect only these bytes\n  -c CHARS\t\tselect only these characters\n  -s\t\t\tonly print lines containing delimiter\n  -z\t\t\tline delimiter is NUL, not newline\n  --complement\t\tcomplement the selection\n  --output-delimiter=STRING\tuse STRING as output delimiter\n  --help\t\tdisplay this help and exit\n  --version\t\toutput version information and exit\n",
            Some("cut (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut delimiter = '\t';
        let mut spec = String::new();
        let mut mode = CutMode::Fields;
        let mut complement = false;
        let mut only_delimited = false;
        let mut zero_terminated = false;
        let mut output_delimiter: Option<String> = None;

        use super::arg_parser::OptArg;
        let (opts, files) = match super::arg_parser::gnu_getopt(
            "cut",
            ctx.args,
            "b:c:d:f:nsz",
            &[
                ("bytes", OptArg::Required, 'b'),
                ("characters", OptArg::Required, 'c'),
                ("complement", OptArg::No, 'C'),
                ("delimiter", OptArg::Required, 'd'),
                ("fields", OptArg::Required, 'f'),
                ("only-delimited", OptArg::No, 's'),
                ("output-delimiter", OptArg::Required, 'O'),
                ("zero-terminated", OptArg::No, 'z'),
            ],
            true,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        for o in opts {
            let val = o.value.unwrap_or_default();
            match o.key {
                // An empty delimiter means NUL, as in GNU cut.
                'd' => delimiter = val.chars().next().unwrap_or('\0'),
                'f' => {
                    spec = val;
                    mode = CutMode::Fields;
                }
                'b' => {
                    spec = val;
                    mode = CutMode::Bytes;
                }
                'c' => {
                    spec = val;
                    mode = CutMode::Chars;
                }
                's' => only_delimited = true,
                'z' => zero_terminated = true,
                'C' => complement = true,
                'O' => output_delimiter = Some(val),
                _ => {} // -n: no-op, as in GNU cut
            }
        }

        if spec.is_empty() {
            return Ok(Self::err("you must specify a list of fields", 1));
        }

        // Parse position specification (supports open-ended ranges like "3-" and "-3")
        let positions = match parse_position_spec(&spec, mode == CutMode::Fields) {
            Ok(positions) => positions,
            Err(message) => {
                return Ok(ExecResult::err(
                    format!("cut: {message}\nTry 'cut --help' for more information.\n"),
                    1,
                ));
            }
        };
        let out_delim = output_delimiter.unwrap_or_else(|| delimiter.to_string());

        let mut delim_buf = [0u8; 4];
        let delim: &[u8] = delimiter.encode_utf8(&mut delim_buf).as_bytes();
        let out_delim = out_delim.into_bytes();

        let select = |units: Vec<&[u8]>| -> Vec<u8> {
            let resolved = resolve_positions(&positions, units.len());
            if complement {
                units
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| resolved.binary_search(&(i + 1)).is_err())
                    .flat_map(|(_, u)| u.iter().copied())
                    .collect()
            } else {
                resolved
                    .iter()
                    .filter_map(|&p| units.get(p - 1))
                    .flat_map(|u| u.iter().copied())
                    .collect()
            }
        };

        let process_line = |line: &[u8]| -> Option<Vec<u8>> {
            match mode {
                CutMode::Bytes => Some(select(line.chunks(1).collect())),
                CutMode::Chars => Some(select(char_units(line))),
                CutMode::Fields => {
                    let parts = split_bytes(line, delim);
                    // Lines without a delimiter print whole unless -s.
                    if parts.len() == 1 {
                        return (!only_delimited).then(|| line.to_vec());
                    }
                    let resolved = resolve_positions(&positions, parts.len());
                    let selected: Vec<&[u8]> = if complement {
                        parts
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| resolved.binary_search(&(i + 1)).is_err())
                            .map(|(_, s)| *s)
                            .collect()
                    } else {
                        resolved
                            .iter()
                            .filter_map(|&f| parts.get(f - 1).copied())
                            .collect()
                    };
                    Some(selected.join(out_delim.as_slice()))
                }
            }
        };

        let mut output: Vec<u8> = Vec::new();
        let line_sep = if zero_terminated { b'\0' } else { b'\n' };

        let process_input = |text: &[u8], output: &mut Vec<u8>| {
            if text.is_empty() {
                return;
            }
            let body = text.strip_suffix(&[line_sep]).unwrap_or(text);
            for line in body.split(|&b| b == line_sep) {
                if let Some(result) = process_line(line) {
                    output.extend_from_slice(&result);
                    output.push(line_sep);
                }
            }
        };

        let mut errors = OperandErrors::default();
        if files.is_empty() || files.iter().all(|f| f.as_str() == "-") {
            if ctx.stdin_stream().is_some() {
                let cut = super::cut_records(line_sep);
                let printed = super::filter_live(&ctx, cut, |piece, out| {
                    process_input(piece, out);
                    true
                });
                match printed.await? {
                    Some(rest) => output = rest,
                    None => return Ok(super::broken_pipe()),
                }
            } else if let Some(stdin) = ctx.stdin_bytes() {
                process_input(stdin, &mut output);
            }
        } else {
            let mut stdin_read = false;
            for file in &files {
                if file.as_str() == "-" {
                    // Read to the end the first time; empty after that.
                    if !std::mem::replace(&mut stdin_read, true) {
                        process_input(ctx.stdin_to_end().await?.as_bytes(), &mut output);
                    }
                    continue;
                }

                let data = match read_operand(&*ctx.fs, ctx.cwd, file, "cut").await {
                    Ok(t) => t,
                    Err(e) => {
                        errors.add(*e);
                        continue;
                    }
                };
                process_input(data.as_bytes(), &mut output);
            }
        }

        Ok(errors.finish(ExecResult::ok_bytes(output)))
    }
}

/// Position in a cut specification — can be open-ended
#[derive(Debug, Clone)]
enum Position {
    Single(usize),
    Range(usize, usize),
    FromStart(usize), // -N (1 to N)
    ToEnd(usize),     // N- (N to end)
}

/// Parse a position specification like "1", "1,3", "1-3", "3-", "-3".
/// `Err` is what GNU cut says about a bad one.
fn parse_position_spec(spec: &str, fields: bool) -> std::result::Result<Vec<Position>, String> {
    let from_one = || {
        Err(if fields {
            "fields are numbered from 1".to_string()
        } else {
            "byte/character positions are numbered from 1".to_string()
        })
    };
    let mut positions = Vec::new();
    let mut rest = spec;
    loop {
        let end = rest.find([',', ' ', '\t']).unwrap_or(rest.len());
        let part = &rest[..end];
        if let Some(bad) = part.find(|c: char| !c.is_ascii_digit() && c != '-') {
            return Err(format!(
                "invalid {} '{}'",
                if fields {
                    "field value"
                } else {
                    "byte/character position"
                },
                &rest[bad..]
            ));
        }
        // Too large for a number is past the end of any line.
        let number = |digits: &str| digits.parse::<usize>().unwrap_or(usize::MAX);
        match part.split_once('-') {
            None if part.is_empty() || number(part) == 0 => return from_one(),
            None => positions.push(Position::Single(number(part))),
            Some((_, end)) if end.contains('-') => {
                return Err(if fields {
                    "invalid field range".to_string()
                } else {
                    "invalid byte or character range".to_string()
                });
            }
            Some(("", "")) => return Err("invalid range with no endpoint: -".to_string()),
            Some((start, _)) if !start.is_empty() && number(start) == 0 => return from_one(),
            Some(("", end)) if number(end) == 0 => {
                return Err("invalid decreasing range".to_string());
            }
            Some(("", end)) => positions.push(Position::FromStart(number(end))),
            Some((start, "")) => positions.push(Position::ToEnd(number(start))),
            Some((start, end)) if number(end) < number(start) => {
                return Err("invalid decreasing range".to_string());
            }
            Some((start, end)) => positions.push(Position::Range(number(start), number(end))),
        }
        match rest.get(end + 1..) {
            Some(next) => rest = next,
            None => return Ok(positions),
        }
    }
}

/// Resolve position specifications into concrete 1-indexed positions
fn resolve_positions(positions: &[Position], total: usize) -> Vec<usize> {
    let mut result = Vec::new();
    for pos in positions {
        match pos {
            Position::Single(n) => {
                if *n > 0 && *n <= total {
                    result.push(*n);
                }
            }
            Position::Range(s, e) => {
                let start = (*s).max(1);
                let end = (*e).min(total);
                for i in start..=end {
                    result.push(i);
                }
            }
            Position::FromStart(n) => {
                for i in 1..=(*n).min(total) {
                    result.push(i);
                }
            }
            Position::ToEnd(n) => {
                let start = (*n).max(1);
                for i in start..=total {
                    result.push(i);
                }
            }
        }
    }
    result.shared_sort();
    result.dedup();
    result
}

/// The tr builtin - translate or delete characters.
///
/// Usage: tr [-d] [-s] [-c/-C] SET1 [SET2]
///
/// Options:
///   -d     Delete characters in SET1
///   -s     Squeeze repeated output characters in SET2 (or SET1 if no SET2)
///   -c/-C  Complement SET1 (use all chars NOT in SET1)
///
/// SET1 and SET2 can contain character ranges like a-z, A-Z, 0-9
/// and POSIX classes like [:lower:], [:upper:], [:digit:], [:alpha:],
/// [:alnum:], [:space:], [:blank:], [:punct:], [:xdigit:], [:print:], [:graph:]
pub struct Tr;

impl BuiltinHelper for Tr {
    const NAME: &'static str = "tr";
}

#[async_trait]
impl Builtin for Tr {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = Self::check_help(
            ctx.args,
            "Usage: tr [OPTION]... SET1 [SET2]\nTranslate, squeeze, and/or delete characters from standard input.\n\n  -d\t\tdelete characters in SET1\n  -s\t\tsqueeze repeated output characters\n  -c, -C\tcomplement SET1\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("tr (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut delete = false;
        let mut squeeze = false;
        let mut complement = false;
        let mut truncate = false;

        // GNU tr stops option parsing at the first operand ("+cCdst").
        let (opts, non_flag_args) = match super::arg_parser::gnu_getopt(
            "tr",
            ctx.args,
            "cCdst",
            &[
                ("complement", super::arg_parser::OptArg::No, 'c'),
                ("delete", super::arg_parser::OptArg::No, 'd'),
                ("squeeze-repeats", super::arg_parser::OptArg::No, 's'),
                ("truncate-set1", super::arg_parser::OptArg::No, 't'),
            ],
            false,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        for o in opts {
            match o.key {
                'd' => delete = true,
                's' => squeeze = true,
                't' => truncate = true,
                _ => complement = true,
            }
        }

        if non_flag_args.is_empty() {
            return Ok(Self::err("missing operand", 1));
        }

        if let Err(msg) = expand_char_set(&non_flag_args[0]) {
            return Ok(Self::err(&msg, 1));
        }
        if !delete && !squeeze && non_flag_args.len() < 2 {
            return Ok(Self::err("missing operand after SET1", 1));
        }
        // GNU rejects operands past the sets it uses instead of reading
        // them as files: one set for `-d`, otherwise two.
        let max_sets = if delete && !squeeze { 1 } else { 2 };
        if let Some(extra) = non_flag_args.get(max_sets) {
            let hint = if max_sets == 1 {
                "\nOnly one string may be given when deleting without squeezing repeats."
            } else {
                ""
            };
            return Ok(Self::err(
                format!("extra operand '{extra}'{hint}\nTry 'tr --help' for more information."),
                1,
            ));
        }
        let spec = TrSpec {
            args: &non_flag_args,
            delete,
            squeeze,
            complement,
            truncate,
            c_locale: ctx.env.get("LC_ALL").is_some_and(|locale| locale == "C"),
        };

        // A pipeline stage translates its input as it arrives, so
        // `yes | tr y n | head -1` ends with SIGPIPE.
        // The last character printed, for `-s` across pieces.
        let mut last = None;
        let out = ctx.stdout_stream();
        let budget = ctx.shell.as_ref().map(|s| s.execution_budget.clone());
        let mut collected = crate::limits::BudgetedBytes::new(budget.as_ref())?;
        let mut input = super::InputChunks::stdin(&ctx)?;
        let cut = |data: &[u8]| {
            if spec.c_locale {
                data.len()
            } else {
                super::cut_utf8(data)
            }
        };
        while let Some(piece) = input.next(cut).await? {
            ctx.consume_budget_work(1)?;
            let piece = ctx.collected_input(piece)?;
            let output = match spec.apply(&piece, &mut last) {
                Ok(output) => output,
                Err(msg) => return Ok(Self::err(&msg, 1)),
            };
            match &out {
                Some(out) if output.is_empty() || out.write(&output).await? => {}
                Some(_) => return Ok(ExecResult::with_code(String::new(), 141)),
                None => collected.try_extend_from_slice(&output)?,
            }
        }
        Ok(ExecResult::ok_bytes(collected.into_parts().0))
    }
}

/// Parsed `tr` operands and flags.
struct TrSpec<'a> {
    args: &'a [String],
    delete: bool,
    squeeze: bool,
    complement: bool,
    /// `-t`: truncate SET1 to the length of SET2 instead of extending SET2.
    truncate: bool,
    /// `LC_ALL=C`: work on bytes, not characters.
    c_locale: bool,
}

impl TrSpec<'_> {
    /// Translate one piece of input; `Err` is a SET diagnostic. `last` is the
    /// last character of the output so far.
    fn apply(
        &self,
        stdin: &crate::StreamData,
        last: &mut Option<char>,
    ) -> std::result::Result<Vec<u8>, String> {
        let (non_flag_args, delete, squeeze, complement) =
            (self.args, self.delete, self.squeeze, self.complement);
        let mut set1 = expand_char_set(&non_flag_args[0])?;
        if self.truncate && !delete && !complement && non_flag_args.len() >= 2 {
            set1.truncate(expand_char_set(&non_flag_args[1])?.len());
        }
        let byte_mode = self.c_locale || stdin.text().is_err();
        if byte_mode && set1.iter().all(|c| (*c as u32) <= u8::MAX as u32) {
            let set2 = if non_flag_args.len() >= 2 {
                Some(expand_char_set(&non_flag_args[1])?)
            } else {
                None
            };
            if set2
                .as_ref()
                .is_none_or(|set| set.iter().all(|c| (*c as u32) <= u8::MAX as u32))
            {
                return Ok(translate_bytes(
                    stdin.as_bytes(),
                    &set1,
                    set2.as_deref(),
                    delete,
                    squeeze,
                    complement,
                    last,
                ));
            }
        }
        if complement {
            // Complement: use all byte-range chars (0-255) NOT in set1.
            // Covers full Latin-1 range so binary data from /dev/urandom
            // (where each byte maps to one char) is handled correctly.
            let original = set1.clone();
            set1 = (0u16..=255)
                .map(|b| b as u8 as char)
                .filter(|c| !original.contains(c))
                .collect();
        }

        let stdin: &str = stdin;

        let result = if delete && squeeze {
            // -ds: delete SET1 chars, then squeeze SET2 chars
            let set2 = if non_flag_args.len() >= 2 {
                expand_char_set(&non_flag_args[1])?
            } else {
                set1.clone()
            };
            let after_delete: String = stdin.chars().filter(|c| !set1.contains(c)).collect();
            squeeze_chars(&after_delete, &set2, last)
        } else if delete {
            stdin
                .chars()
                .filter(|c| !set1.contains(c))
                .collect::<String>()
        } else if squeeze && non_flag_args.len() < 2 {
            // -s with only SET1: squeeze characters in SET1
            squeeze_chars(stdin, &set1, last)
        } else {
            let set2 = expand_char_set(&non_flag_args[1])?;

            let translated: String = stdin
                .chars()
                .map(|c| {
                    if let Some(pos) = set1.iter().position(|&x| x == c) {
                        *set2.get(pos).or(set2.last()).unwrap_or(&c)
                    } else {
                        c
                    }
                })
                .collect();

            if squeeze {
                squeeze_chars(&translated, &set2, last)
            } else {
                translated
            }
        };

        Ok(result.into_bytes())
    }
}

fn translate_bytes(
    stdin: &[u8],
    set1: &[char],
    set2: Option<&[char]>,
    delete: bool,
    squeeze: bool,
    complement: bool,
    last: &mut Option<char>,
) -> Vec<u8> {
    let original: Vec<u8> = set1.iter().map(|c| *c as u8).collect();
    let effective: Vec<u8> = if complement {
        (u8::MIN..=u8::MAX)
            .filter(|byte| !original.contains(byte))
            .collect()
    } else {
        original
    };
    let translated: Vec<u8> = set2
        .map(|set| set.iter().map(|c| *c as u8).collect())
        .unwrap_or_default();

    let mut output = Vec::with_capacity(stdin.len());
    for &byte in stdin {
        if delete && effective.contains(&byte) {
            continue;
        }
        let mapped = if !delete {
            effective
                .iter()
                .position(|candidate| *candidate == byte)
                .and_then(|position| translated.get(position).or(translated.last()))
                .copied()
                .unwrap_or(byte)
        } else {
            byte
        };
        let squeeze_set = if delete {
            &translated
        } else if translated.is_empty() {
            &effective
        } else {
            &translated
        };
        if squeeze && *last == Some(mapped.into()) && squeeze_set.contains(&mapped) {
            continue;
        }
        output.push(mapped);
        *last = Some(mapped.into());
    }
    output
}

/// Squeeze repeated consecutive characters that are in the given set
fn squeeze_chars(s: &str, set: &[char], last_char: &mut Option<char>) -> String {
    let mut result = String::with_capacity(s.len());

    for c in s.chars() {
        if set.contains(&c) && *last_char == Some(c) {
            continue; // skip repeated char in squeeze set
        }
        result.push(c);
        *last_char = Some(c);
    }
    result
}

/// Decode GNU `tr` backslash escapes into `(char, escaped)` tokens so an
/// escaped `-`, `[` or `:` never acts as an operator.
fn tokenize_tr_set(spec: &str) -> Vec<(char, bool)> {
    let chars: Vec<char> = spec.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' || i + 1 == chars.len() {
            // A trailing backslash stands for itself.
            out.push((c, c == '\\'));
            i += 1;
            continue;
        }
        let n = chars[i + 1];
        i += 2;
        let decoded = match n {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '0'..='7' => {
                // Up to three octal digits, never exceeding \377.
                let mut val = n.to_digit(8).unwrap_or(0);
                let mut digits = 1;
                while digits < 3 && i < chars.len() {
                    let Some(d) = chars[i].to_digit(8) else { break };
                    if val * 8 + d > 0o377 {
                        break;
                    }
                    val = val * 8 + d;
                    digits += 1;
                    i += 1;
                }
                char::from_u32(val).unwrap_or('\0')
            }
            other => other,
        };
        out.push((decoded, true));
    }
    out
}

/// Expand a character set specification like "a-z" into a list of characters.
/// Supports backslash escapes (`\n`, `\NNN` octal, ...), ranges, `[=c=]`
/// and POSIX character classes like `[:lower:]`.
fn expand_char_set(spec: &str) -> std::result::Result<Vec<char>, String> {
    let mut chars = Vec::new();
    let toks = tokenize_tr_set(spec);
    let len = toks.len();
    let plain = |i: usize, c: char| i < len && toks[i] == (c, false);
    let mut i = 0;

    while i < len {
        // POSIX character class [:class:] or equivalence class [=c=]
        if plain(i, '[') && (plain(i + 1, ':') || plain(i + 1, '=')) {
            let delim = toks[i + 1].0;
            let close =
                (i + 2..len.saturating_sub(1)).find(|&j| plain(j, delim) && plain(j + 1, ']'));
            if let Some(close) = close {
                let name: String = toks[i + 2..close].iter().map(|t| t.0).collect();
                let known = if delim == '=' {
                    let mut it = name.chars();
                    match (it.next(), it.next()) {
                        (Some(c), None) => {
                            push_char(&mut chars, c)?;
                            true
                        }
                        _ => false,
                    }
                } else {
                    push_char_class(&mut chars, &name)?
                };
                if known {
                    i = close + 2;
                    continue;
                }
            }
        }

        let c = toks[i].0;
        // Range like a-z (endpoints may be escapes)
        if i + 2 < len && plain(i + 1, '-') {
            let end_char = toks[i + 2].0;
            if (end_char as u32) < (c as u32) {
                return Err(format!(
                    "range-endpoints of '{}-{}' are in reverse collating sequence order",
                    c.escape_default(),
                    end_char.escape_default()
                ));
            }
            push_char_range(&mut chars, c, end_char)?;
            i += 3;
        } else {
            push_char(&mut chars, c)?;
            i += 1;
        }
    }

    Ok(chars)
}

/// Push a POSIX class's members in byte order, as GNU expands them
/// (`[:space:]` is `\t\n\v\f\r `, `[:alpha:]` is `A-Za-z`); `false` for
/// an unknown class name.
fn push_char_class(chars: &mut Vec<char>, class_name: &str) -> std::result::Result<bool, String> {
    match class_name {
        "lower" => push_char_range(chars, 'a', 'z')?,
        "upper" => push_char_range(chars, 'A', 'Z')?,
        "digit" => push_char_range(chars, '0', '9')?,
        "alpha" => {
            push_char_range(chars, 'A', 'Z')?;
            push_char_range(chars, 'a', 'z')?;
        }
        "alnum" => {
            push_char_range(chars, '0', '9')?;
            push_char_range(chars, 'A', 'Z')?;
            push_char_range(chars, 'a', 'z')?;
        }
        "space" => push_chars(chars, ['\t', '\n', '\x0b', '\x0c', '\r', ' '])?,
        "blank" => push_chars(chars, ['\t', ' '])?,
        "punct" => {
            for code in 0x21u8..=0x7e {
                let c = code as char;
                if !c.is_ascii_alphanumeric() {
                    push_char(chars, c)?;
                }
            }
        }
        "xdigit" => {
            push_char_range(chars, '0', '9')?;
            push_char_range(chars, 'A', 'F')?;
            push_char_range(chars, 'a', 'f')?;
        }
        "print" => {
            for code in 0x20u8..=0x7e {
                push_char(chars, code as char)?;
            }
        }
        "graph" => {
            for code in 0x21u8..=0x7e {
                push_char(chars, code as char)?;
            }
        }
        "cntrl" => {
            for code in 0u8..=0x1f {
                push_char(chars, code as char)?;
            }
            push_char(chars, 0x7f as char)?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn push_char(chars: &mut Vec<char>, ch: char) -> std::result::Result<(), String> {
    if chars.len() >= MAX_TR_EXPANDED_SET_CHARS {
        return Err("character set expansion too large".to_string());
    }
    chars.push(ch);
    Ok(())
}

fn push_chars(
    chars: &mut Vec<char>,
    values: impl IntoIterator<Item = char>,
) -> std::result::Result<(), String> {
    for ch in values {
        push_char(chars, ch)?;
    }
    Ok(())
}

fn push_char_range(
    chars: &mut Vec<char>,
    start: char,
    end: char,
) -> std::result::Result<(), String> {
    for code in (start as u32)..=(end as u32) {
        if let Some(ch) = char::from_u32(code) {
            push_char(chars, ch)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::InMemoryFs;

    async fn run_cut(args: &[&str], stdin: Option<&str>) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: crate::builtins::test_stream_opt(stdin),
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Cut.execute(ctx).await.unwrap()
    }

    async fn run_tr(args: &[&str], stdin: Option<&str>) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: crate::builtins::test_stream_opt(stdin),
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Tr.execute(ctx).await.unwrap()
    }

    fn expanded(spec: &str) -> Vec<char> {
        expand_char_set(spec).unwrap()
    }

    #[tokio::test]
    async fn test_cut_single_field() {
        let result = run_cut(&["-d", ",", "-f", "2"], Some("a,b,c\n1,2,3\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "b\n2\n");
    }

    #[tokio::test]
    async fn test_cut_multiple_fields() {
        let result = run_cut(&["-d", ",", "-f", "1,3"], Some("a,b,c\n1,2,3\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a,c\n1,3\n");
    }

    #[tokio::test]
    async fn test_cut_field_range() {
        let result = run_cut(&["-d", ",", "-f", "1-2"], Some("a,b,c,d\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a,b\n");
    }

    #[tokio::test]
    async fn test_tr_lowercase_to_uppercase() {
        let result = run_tr(&["a-z", "A-Z"], Some("hello world")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "HELLO WORLD");
    }

    #[tokio::test]
    async fn test_tr_delete() {
        let result = run_tr(&["-d", "aeiou"], Some("hello world")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hll wrld");
    }

    #[tokio::test]
    async fn test_tr_single_char() {
        let result = run_tr(&[":", "-"], Some("a:b:c")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a-b-c");
    }

    #[test]
    fn test_expand_char_set() {
        assert_eq!(expanded("abc"), vec!['a', 'b', 'c']);
        assert_eq!(expanded("a-c"), vec!['a', 'b', 'c']);
        assert_eq!(expanded("0-2"), vec!['0', '1', '2']);
    }

    #[test]
    fn test_expand_char_class_lower() {
        let lower = expanded("[:lower:]");
        assert_eq!(lower.len(), 26);
        assert_eq!(lower[0], 'a');
        assert_eq!(lower[25], 'z');
    }

    #[test]
    fn test_expand_char_class_upper() {
        let upper = expanded("[:upper:]");
        assert_eq!(upper.len(), 26);
        assert_eq!(upper[0], 'A');
        assert_eq!(upper[25], 'Z');
    }

    #[tokio::test]
    async fn test_tr_char_class_lower_to_upper() {
        let result = run_tr(&["[:lower:]", "[:upper:]"], Some("hello world\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "HELLO WORLD\n");
    }

    #[test]
    fn test_parse_position_spec() {
        // Resolved against 10 total positions
        let resolve = |spec: &str| resolve_positions(&parse_position_spec(spec, true).unwrap(), 10);
        assert_eq!(resolve("1"), vec![1]);
        assert_eq!(resolve("1,3"), vec![1, 3]);
        assert_eq!(resolve("1-3"), vec![1, 2, 3]);
        assert_eq!(resolve("1,3-5"), vec![1, 3, 4, 5]);
        assert_eq!(resolve("3-"), vec![3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(resolve("-3"), vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn test_cut_char_mode() {
        let result = run_cut(&["-c", "1-5"], Some("hello world\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hello\n");
    }

    #[tokio::test]
    async fn test_cut_complement() {
        let result = run_cut(&["-d", ",", "--complement", "-f", "2"], Some("a,b,c,d\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a,c,d\n");
    }

    #[tokio::test]
    async fn test_cut_only_delimited() {
        let result = run_cut(
            &["-d", ",", "-f", "1", "-s"],
            Some("a,b,c\nno delim\nx,y\n"),
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\nx\n");
    }

    #[tokio::test]
    async fn test_tr_squeeze() {
        let result = run_tr(&["-s", "eol "], Some("heeelllo   wooorld\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "helo world\n");
    }

    #[tokio::test]
    async fn test_tr_complement_delete() {
        let result = run_tr(&["-cd", "0-9\n"], Some("hello123\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "123\n");
    }

    #[tokio::test]
    async fn test_tr_complement_uppercase_c() {
        // -C is POSIX alias for -c (complement)
        let result = run_tr(&["-Cd", "0-9\n"], Some("hello123\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "123\n");
    }

    #[tokio::test]
    async fn test_tr_combined_flags_ds() {
        // -ds: delete SET1 chars, then squeeze SET2 chars
        let result = run_tr(&["-ds", "aeiou", " "], Some("the  quick  fox\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "th qck fx\n");
    }

    #[test]
    fn test_expand_char_class_punct() {
        let punct = expanded("[:punct:]");
        assert!(punct.contains(&'!'));
        assert!(punct.contains(&'.'));
        assert!(punct.contains(&','));
        assert!(punct.contains(&'@'));
        assert!(punct.contains(&'#'));
        assert!(!punct.contains(&'a'));
        assert!(!punct.contains(&'0'));
        assert!(!punct.contains(&' '));
    }

    #[test]
    fn test_expand_char_class_xdigit() {
        let xdigit = expanded("[:xdigit:]");
        assert_eq!(xdigit.len(), 22); // 0-9 + A-F + a-f
        assert!(xdigit.contains(&'0'));
        assert!(xdigit.contains(&'9'));
        assert!(xdigit.contains(&'A'));
        assert!(xdigit.contains(&'F'));
        assert!(xdigit.contains(&'a'));
        assert!(xdigit.contains(&'f'));
        assert!(!xdigit.contains(&'G'));
        assert!(!xdigit.contains(&'g'));
    }

    #[test]
    fn test_expand_char_class_digit() {
        let digit = expanded("[:digit:]");
        assert_eq!(digit.len(), 10);
        assert_eq!(digit[0], '0');
        assert_eq!(digit[9], '9');
    }

    #[test]
    fn test_expand_char_class_alpha() {
        let alpha = expanded("[:alpha:]");
        assert_eq!(alpha.len(), 52);
        assert!(alpha.contains(&'a'));
        assert!(alpha.contains(&'z'));
        assert!(alpha.contains(&'A'));
        assert!(alpha.contains(&'Z'));
    }

    #[test]
    fn test_expand_char_class_alnum() {
        let alnum = expanded("[:alnum:]");
        assert_eq!(alnum.len(), 62);
        assert!(alnum.contains(&'a'));
        assert!(alnum.contains(&'0'));
        assert!(alnum.contains(&'Z'));
    }

    #[test]
    fn test_expand_char_class_space() {
        let space = expanded("[:space:]");
        assert!(space.contains(&' '));
        assert!(space.contains(&'\t'));
        assert!(space.contains(&'\n'));
        assert!(space.contains(&'\r'));
    }

    #[test]
    fn test_expand_char_class_blank() {
        let blank = expanded("[:blank:]");
        assert_eq!(blank.len(), 2);
        assert!(blank.contains(&' '));
        assert!(blank.contains(&'\t'));
    }

    #[test]
    fn test_expand_char_class_cntrl() {
        let cntrl = expanded("[:cntrl:]");
        assert!(cntrl.contains(&'\0'));
        assert!(cntrl.contains(&'\x1f'));
        assert!(cntrl.contains(&'\x7f'));
        assert!(!cntrl.contains(&' '));
    }

    #[tokio::test]
    async fn test_tr_delete_punct() {
        let result = run_tr(&["-d", "[:punct:]"], Some("hello, world!\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hello world\n");
    }

    #[tokio::test]
    async fn test_tr_squeeze_spaces() {
        let result = run_tr(&["-s", "[:space:]"], Some("hello   world\n\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hello world\n");
    }

    #[tokio::test]
    async fn test_tr_translate_with_squeeze() {
        let result = run_tr(&["-s", "a-z", "A-Z"], Some("aabbcc\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "ABC\n");
    }

    #[tokio::test]
    async fn test_cut_byte_mode() {
        // -b is alias for -c
        let result = run_cut(&["-b", "1-5"], Some("hello world\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hello\n");
    }

    #[tokio::test]
    async fn test_cut_byte_mode_inline() {
        let result = run_cut(&["-b1,3,5"], Some("hello\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hlo\n");
    }

    #[tokio::test]
    async fn test_tr_complement_squeeze() {
        // -cs: complement SET1, then squeeze result chars in SET2
        let result = run_tr(&["-cs", "[:alpha:]", "\n"], Some("hello 123 world\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hello\nworld\n");
    }

    #[tokio::test]
    async fn test_tr_multibyte_utf8() {
        // Translate multi-byte chars: ä -> x
        let result = run_tr(&["ä", "x"], Some("hällo\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "hxllo\n");
    }

    #[tokio::test]
    async fn test_tr_multibyte_utf8_range() {
        // Multi-byte char in set preserved (not corrupted)
        let result = run_tr(&["über", "UBER"], Some("über\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "UBER\n");
    }

    #[tokio::test]
    async fn test_cut_multibyte_utf8_chars() {
        // cut -c with multi-byte input selects chars not bytes
        let result = run_cut(&["-c", "1-3"], Some("äöü\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "äöü\n");
    }

    #[test]
    fn test_expand_char_set_rejects_large_unicode_range() {
        let err = expand_char_set("a-\u{10ffff}").unwrap_err();
        assert_eq!(err, "character set expansion too large");
    }

    #[tokio::test]
    async fn test_tr_rejects_large_unicode_range() {
        let result = run_tr(&["a-\u{10ffff}", "x"], Some("abc")).await;
        assert_eq!(result.exit_code, 1);
        assert_eq!(result.stderr, "tr: character set expansion too large\n");
    }

    #[test]
    fn test_expand_char_set_multibyte() {
        let chars = expanded("äöü");
        assert_eq!(chars, vec!['ä', 'ö', 'ü']);
    }

    #[tokio::test]
    async fn test_cut_rejects_unknown_option() {
        let result = run_cut(&["-Q", "-f1"], Some("a\n")).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_tr_rejects_unknown_option() {
        let result = run_tr(&["-Q", "a", "b"], Some("a\n")).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[test]
    fn test_expand_char_set_escapes() {
        assert_eq!(expanded("\\101"), vec!['A']);
        assert_eq!(expanded("\\1018"), vec!['A', '8']);
        assert_eq!(expanded("\\0-\\2"), vec!['\0', '\x01', '\x02']);
        assert_eq!(expanded("a\\-"), vec!['a', '-']);
        assert_eq!(expanded("x\\"), vec!['x', '\\']);
        assert_eq!(expanded("[=a=]"), vec!['a']);
        assert!(expand_char_set("z-a").is_err());
    }

    #[tokio::test]
    async fn test_tr_truncate_and_long_complement() {
        let result = run_tr(&["-t", "abcd", "xy"], Some("abcd\n")).await;
        assert_eq!(result.stdout, "xycd\n");
        let result = run_tr(&["--complement", "-s", "a"], Some("aabbc\n")).await;
        assert_eq!(result.stdout, "aabc\n");
    }

    #[tokio::test]
    async fn test_cut_bundled_and_long_options() {
        let result = run_cut(&["-sf1"], Some("a\tb\nc\n")).await;
        assert_eq!(result.stdout, "a\n");
        let result = run_cut(
            &["--delimiter=:", "--fields=2", "--complement"],
            Some("a:b\n"),
        )
        .await;
        assert_eq!(result.stdout, "a\n");
        // Lines without the delimiter print whole; empty lines are kept.
        let result = run_cut(&["-d:", "-f2"], Some("abc\n\nx:y\n")).await;
        assert_eq!(result.stdout, "abc\n\ny\n");
    }
}
