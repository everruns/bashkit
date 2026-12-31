//! Patches as mail: mailboxes into messages, messages into author, date,
//! subject, text and patch.

use base64::Engine;

use crate::object::is_blank_line;

// ---- mailboxes ----

/// `From someone Mon Sep 17 00:00:00 2001`, which begins a message.
fn is_from_line(line: &[u8]) -> bool {
    if line.len() < 20 || !line.starts_with(b"From ") {
        return false;
    }
    let digit = |at: Option<usize>| {
        at.and_then(|at| line.get(at))
            .is_some_and(u8::is_ascii_digit)
    };
    let Some(colon) = line.iter().rposition(|b| *b == b':') else {
        return false;
    };
    if ![
        colon.checked_sub(4),
        colon.checked_sub(2),
        colon.checked_sub(1),
        Some(colon + 1),
        Some(colon + 2),
    ]
    .into_iter()
    .all(digit)
    {
        return false;
    }
    let rest = String::from_utf8_lossy(line.get(colon + 3..).unwrap_or_default()).into_owned();
    let year: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    year.parse::<u32>().is_ok_and(|y| y > 90)
}

fn is_quoted_from(line: &[u8]) -> bool {
    line.first() == Some(&b'>')
        && line[line.iter().take_while(|b| **b == b'>').count()..].starts_with(b"From ")
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SplitOptions {
    pub(crate) keep_cr: bool,
    /// Text without a `From ` line is one message.
    pub(crate) allow_bare: bool,
    pub(crate) mboxrd: bool,
}

/// The messages of a mailbox. `None`: this is not one.
pub(crate) fn split_mbox(data: &[u8], options: SplitOptions) -> Option<Vec<Vec<u8>>> {
    let start = data.iter().position(|b| !b.is_ascii_whitespace())?;
    // Blanks before the text go, up to the line that it is on.
    let data = &data[start..];
    let mut out: Vec<Vec<u8>> = Vec::new();
    for line in data.split_inclusive(|b| *b == b'\n') {
        let starts = is_from_line(line);
        if out.is_empty() && !starts && !options.allow_bare {
            return None;
        }
        if starts || out.is_empty() {
            out.push(Vec::new());
        }
        let message = out.last_mut()?;
        let line = if options.mboxrd && is_quoted_from(line) {
            &line[1..]
        } else {
            line
        };
        match line.strip_suffix(b"\r\n") {
            Some(text) if !options.keep_cr => {
                message.extend_from_slice(text);
                message.push(b'\n');
            }
            _ => message.extend_from_slice(line),
        }
    }
    Some(out)
}

// ---- one message ----

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum Keep {
    /// Take `Re:` and everything in brackets off the subject.
    #[default]
    Nothing,
    Brackets,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum QuotedCr {
    #[default]
    Warn,
    Strip,
    Keep,
}

impl QuotedCr {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "nowarn" => Self::Keep,
            "warn" => Self::Warn,
            "strip" => Self::Strip,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct InfoOptions {
    pub(crate) keep: Keep,
    pub(crate) message_id: bool,
    pub(crate) scissors: bool,
    pub(crate) inbody: bool,
    /// Convert to this encoding, UTF-8 by default. `None` leaves it alone.
    pub(crate) charset: Option<String>,
    pub(crate) quoted_cr: QuotedCr,
}

impl Default for InfoOptions {
    fn default() -> Self {
        Self {
            keep: Keep::Nothing,
            message_id: false,
            scissors: false,
            inbody: true,
            charset: Some("UTF-8".into()),
            quoted_cr: QuotedCr::Warn,
        }
    }
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Info {
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) subject: String,
    pub(crate) date: String,
    /// Which of the three were there at all.
    pub(crate) seen: [bool; 3],
    pub(crate) message: Vec<u8>,
    pub(crate) patch: Vec<u8>,
    pub(crate) patch_lines: usize,
    pub(crate) quoted_cr: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Transfer {
    #[default]
    Plain,
    Quoted,
    Base64,
}

#[derive(Clone, Default)]
struct Part {
    transfer: Transfer,
    charset: String,
    flowed: bool,
    delsp: bool,
}

const FIELDS: [&str; 3] = ["From", "Subject", "Date"];

struct Reader<'a> {
    options: &'a InfoOptions,
    lines: std::iter::Peekable<Box<dyn Iterator<Item = &'a [u8]> + 'a>>,
    part: Part,
    boundaries: Vec<Vec<u8>>,
    /// Headers of the message, and those at the start of its text.
    outer: [Option<String>; 3],
    inner: [Option<String>; 3],
    message_id: Option<String>,
    at_start: bool,
    pending: Vec<u8>,
    in_patch: bool,
    log: Vec<u8>,
    patch: Vec<u8>,
    patch_lines: usize,
    quoted_cr: bool,
    error: Option<String>,
}

/// `Name: value` for a header we look for.
fn header<'a>(line: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let rest = line.get(name.len()..)?;
    (line[..name.len()].eq_ignore_ascii_case(name.as_bytes()) && rest.first() == Some(&b':'))
        .then(|| &rest[1..])
}

/// `boundary="..."` and its kin inside a header.
fn attribute(line: &str, name: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let at = lower.find(name)? + name.len();
    let rest = &line[at..];
    Some(match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or("").to_string(),
        None => rest
            .split([';', ' ', '\t', '\n'])
            .next()
            .unwrap_or("")
            .to_string(),
    })
}

fn is_header(line: &[u8]) -> bool {
    if line.starts_with(b"From ") || line.starts_with(b">From ") {
        return true;
    }
    match line.iter().position(|b| *b == b':') {
        Some(at) => line[..at].iter().all(|b| (33..=126).contains(b)),
        None => false,
    }
}

pub(crate) fn decode_quoted(text: &[u8], underscore: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&b) = text.get(at) {
        at += 1;
        if b == b'=' {
            match text.get(at) {
                None => break,
                Some(b'\n') => {
                    at += 1;
                    continue;
                }
                Some(_) => {
                    let hex = text
                        .get(at..at + 2)
                        .and_then(|h| std::str::from_utf8(h).ok())
                        .and_then(|h| u8::from_str_radix(h, 16).ok());
                    if let Some(value) = hex {
                        out.push(value);
                        at += 2;
                        continue;
                    }
                }
            }
        }
        out.push(if underscore && b == b'_' { b' ' } else { b });
    }
    out
}

fn decode_base64(text: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = text
        .iter()
        .copied()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        .collect();
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    // One letter too many carries no whole byte.
    let clean = if clean.len() % 4 == 1 {
        &clean[..clean.len() - 1]
    } else {
        &clean[..]
    };
    engine.decode(clean).unwrap_or_default()
}

/// Text of an encoding as UTF-8. `None`: an encoding nobody knows.
pub(crate) fn to_utf8(data: &[u8], charset: &str) -> Option<Vec<u8>> {
    let utf8 =
        |c: &str| c.is_empty() || c.eq_ignore_ascii_case("utf-8") || c.eq_ignore_ascii_case("utf8");
    if utf8(charset) || charset.eq_ignore_ascii_case("us-ascii") {
        return Some(data.to_vec());
    }
    let encoding = encoding_rs::Encoding::for_label(charset.trim().as_bytes())?;
    Some(
        encoding
            .decode_without_bom_handling(data)
            .0
            .into_owned()
            .into_bytes(),
    )
}

/// `=?utf-8?q?J=C3=B8rg?=`
fn decode_words(text: &str, target: Option<&str>) -> Result<String, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut rest = text;
    let mut after_word = false;
    while let Some(at) = rest.find("=?") {
        let word = (|| {
            let (charset, more) = rest[at + 2..].split_once('?')?;
            let (kind, more) = more.split_once('?')?;
            let (body, more) = more.split_once("?=")?;
            let bytes = match kind {
                "q" | "Q" => decode_quoted(body.as_bytes(), true),
                "b" | "B" => decode_base64(body.as_bytes()),
                _ => return None,
            };
            Some((charset, bytes, more))
        })();
        let Some((charset, bytes, more)) = word else {
            break;
        };
        // Blanks between two such words are not part of the text.
        if !after_word || !rest[..at].trim().is_empty() {
            out.extend_from_slice(&rest.as_bytes()[..at]);
        }
        out.extend(match target {
            None => bytes,
            Some(_) => to_utf8(&bytes, charset).ok_or_else(|| cannot(charset, target))?,
        });
        rest = more;
        after_word = true;
    }
    out.extend_from_slice(rest.as_bytes());
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn cannot(charset: &str, target: Option<&str>) -> String {
    format!(
        "cannot convert from {charset} to {}",
        target.unwrap_or("UTF-8")
    )
}

/// `---- 8< ---- cut here ---- 8< ----`
fn is_scissors(line: &[u8]) -> bool {
    let (mut marks, mut gap, mut scissors) = (0, 0, 0);
    let (mut first, mut last) = (None, 0);
    let mut inside = false;
    let mut at = 0;
    while let Some(&b) = line.get(at) {
        if b.is_ascii_whitespace() {
            if inside {
                marks += 1;
                gap += 1;
            }
            at += 1;
            continue;
        }
        last = at;
        first.get_or_insert(at);
        if b == b'-' {
            inside = true;
            marks += 1;
        } else if [&b">8"[..], b"8<", b">%", b"%<"]
            .iter()
            .any(|s| line[at..].starts_with(s))
        {
            inside = true;
            marks += 2;
            scissors += 2;
            at += 1;
            last = at;
        } else {
            inside = false;
        }
        at += 1;
    }
    let visible = first.map_or(0, |f| last - f + 1);
    scissors > 0 && visible >= 8 && visible < marks * 3 && gap * 2 < marks
}

/// Where the text ends and the patch starts.
fn is_patch_start(line: &[u8]) -> bool {
    if line.starts_with(b"diff -") || line.starts_with(b"Index: ") {
        return true;
    }
    match line.strip_prefix(b"---") {
        Some([b' ', next, ..]) if !next.is_ascii_whitespace() => true,
        Some(rest) => rest.last() == Some(&b'\n') && rest.iter().all(u8::is_ascii_whitespace),
        None => false,
    }
}

impl<'a> Reader<'a> {
    fn fail(&mut self, message: String) {
        self.error.get_or_insert(message);
    }

    /// One header with its continuation lines, or `None` at the first line
    /// that is not one. A blank line is taken.
    fn next_header(&mut self) -> Option<String> {
        let line = self.lines.peek()?;
        if is_blank_line(line) {
            self.lines.next();
            return None;
        }
        if !is_header(line.trim_ascii_end()) {
            return None;
        }
        let mut out = self.lines.next()?.trim_ascii_end().to_vec();
        while let Some(more) = self
            .lines
            .next_if(|l| matches!(l.first(), Some(b' ' | b'\t')))
        {
            out.push(b' ');
            out.extend_from_slice(more[1..].trim_ascii_end());
        }
        Some(
            String::from_utf8(out).unwrap_or_else(|e| match to_utf8(e.as_bytes(), "latin1") {
                Some(text) => String::from_utf8_lossy(&text).into_owned(),
                None => String::new(),
            }),
        )
    }

    /// Headers of the message or of a part.
    fn headers(&mut self, outer: bool) {
        while let Some(line) = self.next_header() {
            if outer {
                for (n, name) in FIELDS.iter().enumerate() {
                    if self.outer[n].is_none()
                        && let Some(value) = header(line.as_bytes(), name)
                    {
                        let value = String::from_utf8_lossy(value).into_owned();
                        match decode_words(&value, self.options.charset.as_deref()) {
                            Ok(value) => self.outer[n] = Some(value),
                            Err(e) => self.fail(e),
                        }
                    }
                }
            }
            let decoded = |value: &[u8]| {
                let value = String::from_utf8_lossy(value).into_owned();
                decode_words(&value, self.options.charset.as_deref()).unwrap_or(value)
            };
            if let Some(value) = header(line.as_bytes(), "Content-Type") {
                let value = decoded(value);
                if let Some(boundary) = attribute(&value, "boundary=") {
                    if self.boundaries.len() >= 5 {
                        self.fail("Too many boundaries to handle".into());
                        return;
                    }
                    self.boundaries.push(format!("--{boundary}").into_bytes());
                }
                self.part.flowed =
                    attribute(&value, "format=").is_some_and(|f| f.eq_ignore_ascii_case("flowed"));
                self.part.delsp =
                    attribute(&value, "delsp=").is_some_and(|f| f.eq_ignore_ascii_case("yes"));
                if let Some(charset) = attribute(&value, "charset=") {
                    self.part.charset = charset;
                }
            } else if let Some(value) = header(line.as_bytes(), "Content-Transfer-Encoding") {
                let value = decoded(value).to_ascii_lowercase();
                self.part.transfer = if value.contains("base64") {
                    Transfer::Base64
                } else if value.contains("quoted-printable") {
                    Transfer::Quoted
                } else {
                    Transfer::Plain
                };
            } else if let Some(value) = header(line.as_bytes(), "Message-ID")
                && self.options.message_id
            {
                self.message_id = Some(decoded(value).trim().to_string());
            }
        }
    }

    /// Go on to the text behind the next boundary. False at the end.
    fn next_part(&mut self, line: &[u8]) -> bool {
        let mut line = line.to_vec();
        loop {
            let Some(boundary) = self.boundaries.last() else {
                return false;
            };
            if line.starts_with(boundary) {
                if !line[boundary.len()..].starts_with(b"--") {
                    break;
                }
                // The last part of this level is over.
                self.boundaries.pop();
                self.text(b"\n");
                if self.boundaries.is_empty() {
                    // What follows is taken as text of the message.
                    self.part = Part::default();
                    return self.lines.peek().is_some();
                }
            }
            let Some(next) = self.lines.next() else {
                return false;
            };
            line = next.to_vec();
        }
        self.part = Part::default();
        self.headers(false);
        // The line end that the blank line stood for.
        self.text(b"\n");
        true
    }

    fn body(&mut self) {
        if !self.boundaries.is_empty() {
            let Some(line) = self.lines.next().map(<[u8]>::to_vec) else {
                return;
            };
            if !self.next_part(&line) {
                return;
            }
        }
        let mut before: Vec<u8> = Vec::new();
        while let Some(line) = self.lines.next() {
            if self.boundaries.last().is_some_and(|b| line.starts_with(b)) {
                if !before.is_empty() {
                    let rest = std::mem::take(&mut before);
                    self.text(&rest);
                }
                if !self.next_part(line) {
                    break;
                }
                continue;
            }
            match self.part.transfer {
                Transfer::Plain if self.part.flowed => self.flowed(&mut before, line),
                Transfer::Plain => self.text(line),
                kind => {
                    let decoded = match kind {
                        Transfer::Base64 => decode_base64(line),
                        _ => decode_quoted(line, false),
                    };
                    before.extend(decoded);
                    let whole = before
                        .iter()
                        .rposition(|b| *b == b'\n')
                        .map_or(0, |at| at + 1);
                    let rest = before.split_off(whole);
                    for line in
                        std::mem::replace(&mut before, rest).split_inclusive(|b| *b == b'\n')
                    {
                        self.quoted_line(line);
                    }
                }
            }
            if self.error.is_some() {
                return;
            }
        }
        if !before.is_empty() {
            self.text(&before);
        }
        if !self.pending.is_empty() {
            self.end_pending();
        }
    }

    fn quoted_line(&mut self, line: &[u8]) {
        if let Some(text) = line.strip_suffix(b"\r\n") {
            match self.options.quoted_cr {
                QuotedCr::Strip => {
                    let mut line = text.to_vec();
                    line.push(b'\n');
                    return self.text(&line);
                }
                QuotedCr::Warn => self.quoted_cr = true,
                QuotedCr::Keep => {}
            }
        }
        self.text(line);
    }

    /// Lines that a mail program broke come together again.
    fn flowed(&mut self, before: &mut Vec<u8>, line: &[u8]) {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        if text == b"-- " {
            if !before.is_empty() {
                before.push(b'\n');
                let joined = std::mem::take(before);
                self.text(&joined);
            }
            return self.text(line);
        }
        let line = if line.first() == Some(&b' ') {
            &line[1..]
        } else {
            line
        };
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        if text.last() == Some(&b' ') {
            before.extend_from_slice(if self.part.delsp {
                &text[..text.len() - 1]
            } else {
                text
            });
            return;
        }
        let mut joined = std::mem::take(before);
        joined.extend_from_slice(line);
        self.text(&joined);
    }

    /// Take the header gathered so far into account.
    fn end_pending(&mut self) {
        let text = String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned();
        for (n, name) in FIELDS.iter().enumerate() {
            if self.inner[n].is_none()
                && let Some(value) = header(text.as_bytes(), name)
            {
                let value = String::from_utf8_lossy(value).into_owned();
                match decode_words(&value, self.options.charset.as_deref()) {
                    Ok(value) => self.inner[n] = Some(value),
                    Err(e) => self.fail(e),
                }
                return;
            }
        }
    }

    /// Whether the line is a header at the start of the text.
    fn inner_header(&mut self, line: &[u8]) -> bool {
        if !self.pending.is_empty() && matches!(line.first(), Some(b' ' | b'\t')) {
            if self.options.scissors && is_scissors(line) {
                self.end_pending();
                return false;
            }
            if self.pending.last() == Some(&b'\n') {
                self.pending.pop();
            }
            self.pending.extend_from_slice(line);
            return true;
        }
        if !self.pending.is_empty() {
            self.end_pending();
        }
        if let Some(rest) = line.strip_prefix(b">From ") {
            return rest.len() > 40
                && rest[..40].iter().all(u8::is_ascii_hexdigit)
                && rest[40..].trim_ascii() == b"Mon Sep 17 00:00:00 2001";
        }
        if line.starts_with(b"[PATCH]") && line.get(7).is_some_and(u8::is_ascii_whitespace) {
            self.inner[1] = Some(String::from_utf8_lossy(line).into_owned());
            return true;
        }
        let known = FIELDS
            .iter()
            .enumerate()
            .any(|(n, name)| self.inner[n].is_none() && header(line, name).is_some());
        if known {
            self.pending.extend_from_slice(line);
        }
        known
    }

    /// One line of text, decoded.
    fn text(&mut self, line: &[u8]) {
        if self.in_patch {
            self.patch.extend_from_slice(line);
            self.patch_lines += 1;
            return;
        }
        if self.at_start {
            if is_blank_line(line) && line.iter().all(|b| *b == b'\n') {
                if !self.pending.is_empty() {
                    self.end_pending();
                    self.at_start = false;
                }
                return;
            }
            if self.options.inbody && self.inner_header(line) {
                return;
            }
            self.at_start = false;
        }
        let line = match &self.options.charset {
            None => line.to_vec(),
            Some(target) => match to_utf8(line, &self.part.charset) {
                Some(text)
                    if self.part.charset.is_empty() && std::str::from_utf8(&text).is_err() =>
                {
                    to_utf8(line, "latin1").unwrap_or(text)
                }
                Some(text) => text,
                None => {
                    let message = cannot(&self.part.charset, Some(target));
                    return self.fail(message);
                }
            },
        };
        if self.options.scissors && is_scissors(&line) {
            self.log.clear();
            self.inner = Default::default();
            self.at_start = true;
            return;
        }
        if is_patch_start(&line) {
            if let Some(id) = &self.message_id {
                self.log.extend(format!("Message-ID: {id}\n").bytes());
            }
            self.in_patch = true;
            self.patch.extend_from_slice(&line);
            self.patch_lines += 1;
            return;
        }
        self.log.extend_from_slice(&line);
    }
}

/// One blank for each run of them.
fn clean_space(text: &str) -> String {
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_subject(text: &str, keep: Keep) -> String {
    let mut kept = String::new();
    let mut rest = text;
    loop {
        if rest.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("re:")) {
            rest = &rest[3..];
        } else if let Some(more) = rest.strip_prefix([' ', '\t', ':']) {
            rest = more;
        } else if rest.starts_with('[')
            && let Some(end) = rest.find(']')
        {
            let (tag, more) = rest.split_at(end + 1);
            if keep == Keep::Brackets && !tag.contains("PATCH") {
                kept.push_str(tag);
                if let Some(more) = more.strip_prefix(' ') {
                    kept.push(' ');
                    rest = more;
                    continue;
                }
            }
            rest = more;
        } else {
            break;
        }
    }
    kept.push_str(rest);
    kept.trim().to_string()
}

/// Quotes and comments of a mail address, taken as text.
fn unquote_name(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    let mut quoted = false;
    let mut depth = 0;
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted || depth > 0 => out.extend(chars.next()),
            '"' if depth == 0 => quoted = !quoted,
            '(' if !quoted => {
                depth += 1;
                out.push('(');
            }
            ')' if !quoted && depth > 0 => {
                depth -= 1;
                out.push(')');
            }
            c => out.push(c),
        }
    }
    out
}

/// Name and address of `A U Thor <author@example.com>` and other forms.
fn person(text: &str) -> (String, String) {
    let text = unquote_name(text);
    let sane = |name: String, email: &str| {
        if name.is_empty() || name.len() > 60 || name.contains(['@', '<', '>']) {
            email.to_string()
        } else {
            name
        }
    };
    let Some(at) = text.find('@') else {
        // Not an address, but maybe something in brackets.
        let Some((name, rest)) = text.split_once('<') else {
            return (String::new(), String::new());
        };
        let email = rest.split('>').next().unwrap_or("").to_string();
        return (sane(clean_space(name), &email), email);
    };
    let ends = |c: char| c.is_ascii_whitespace() || c == '<' || c == '>' || c == '(' || c == ')';
    let start = text[..at]
        .rfind(|c: char| c.is_ascii_whitespace() || c == '<')
        .map_or(0, |n| n + 1);
    let end = text[at..].find(ends).map_or(text.len(), |n| at + n);
    let email = text[start..end].to_string();
    let before = text[..start].strip_suffix('<').unwrap_or(&text[..start]);
    let after = text[end..].strip_prefix('>').unwrap_or(&text[end..]);
    let name = clean_space(&format!("{before}{after}"));
    let name = match name.strip_prefix('(').and_then(|n| n.strip_suffix(')')) {
        Some(inner) => inner.to_string(),
        None => name,
    };
    (sane(name, &email), email)
}

/// Take a message apart. The error is one line for the user.
pub(crate) fn read_mail(data: &[u8], options: &InfoOptions) -> Result<Info, String> {
    let start = data.iter().position(|b| !b.is_ascii_whitespace());
    let Some(start) = start else {
        return Err("empty patch".into());
    };
    let lines: Box<dyn Iterator<Item = &[u8]>> =
        Box::new(data[start..].split_inclusive(|b| *b == b'\n'));
    let mut reader = Reader {
        options,
        lines: lines.peekable(),
        part: Part::default(),
        boundaries: Vec::new(),
        outer: Default::default(),
        inner: Default::default(),
        message_id: None,
        at_start: true,
        pending: Vec::new(),
        in_patch: false,
        log: Vec::new(),
        patch: Vec::new(),
        patch_lines: 0,
        quoted_cr: false,
        error: None,
    };
    reader.headers(true);
    if reader.error.is_none() {
        reader.body();
    }
    if let Some(error) = reader.error {
        return Err(error);
    }
    let [from, subject, date] =
        std::array::from_fn(|n| reader.inner[n].take().or(reader.outer[n].take()));
    let mut info = Info {
        seen: [from.is_some(), subject.is_some(), date.is_some()],
        ..Info::default()
    };
    if let Some(from) = from {
        (info.name, info.email) = person(&from);
    }
    if let Some(subject) = subject {
        info.subject = match options.keep {
            Keep::All => subject.trim().to_string(),
            keep => clean_space(&clean_subject(&subject, keep)),
        };
    }
    info.date = clean_space(&date.unwrap_or_default());
    info.message = reader.log;
    info.patch = reader.patch;
    info.patch_lines = reader.patch_lines;
    info.quoted_cr = reader.quoted_cr;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Info {
        read_mail(text.as_bytes(), &InfoOptions::default()).unwrap()
    }

    #[test]
    fn a_plain_patch() {
        let info = read(
            "From 0123 Mon Sep 17 00:00:00 2001\nFrom: \"Ann, B.\" <ann@example.com>\nDate: Mon, 1 Jan 2024 10:00:00 +0100\n\
             Subject: [PATCH 1/2] A subject that\n goes on\n\nBody.\n\n---\n a | 1 +\n\ndiff --git a/a b/a\n",
        );
        assert_eq!(
            (info.name.as_str(), info.email.as_str()),
            ("Ann, B.", "ann@example.com")
        );
        assert_eq!(info.subject, "A subject that goes on");
        assert_eq!(info.message, b"Body.\n\n");
        assert!(info.patch.starts_with(b"---\n a | 1 +\n"));
    }

    #[test]
    fn encoded_words_join() {
        let info = read(
            "From: =?UTF-8?q?J=C3=B8rg?= <j@x.org>\nSubject: =?utf-8?b?w6k=?= =?ISO-8859-1?q?=E9?= x\n\nhi\n",
        );
        assert_eq!(info.name, "Jørg");
        assert_eq!(info.subject, "éé x");
    }

    #[test]
    fn headers_in_the_text_win() {
        let info = read(
            "From: a <a@x>\nSubject: one\n\nFrom: b <b@x>\nSubject: two\n  more\n\ntext\n---\ndiff --git a b\n",
        );
        assert_eq!(info.email, "b@x");
        assert_eq!(info.subject, "two more");
        assert_eq!(info.message, b"text\n");
    }

    #[test]
    fn parts_and_transfer_encodings() {
        let info = read(
            "From: a <a@x>\nSubject: s\nContent-Type: multipart/mixed; boundary=\"zz\"\n\npreamble\n--zz\n\
             Content-Type: text/plain; charset=ISO-8859-1\nContent-Transfer-Encoding: quoted-printable\n\n=E9=\nx\n--zz\n\
             Content-Transfer-Encoding: base64\n\nLS0tCmRpZmYgLS1naXQKLQo=\n--zz--\n",
        );
        assert!(String::from_utf8_lossy(&info.message).contains("éx"));
        assert!(info.patch.starts_with(b"---\ndiff --git\n-\n"));
    }

    #[test]
    fn scissors_drop_what_is_before() {
        let options = InfoOptions {
            scissors: true,
            ..Default::default()
        };
        let info = read_mail(
            b"From: a <a@x>\nSubject: s\n\nnoise\n-- >8 -- cut -- >8 --\nSubject: real\n\nmsg\n",
            &options,
        )
        .unwrap();
        assert_eq!(
            (info.subject.as_str(), &info.message[..]),
            ("real", &b"msg\n"[..])
        );
        assert!(!is_scissors(b"--------\n"));
    }

    #[test]
    fn mailboxes() {
        let mail = "From a@b Mon Sep 17 00:00:00 2001\nSubject: x\n\n>From here\r\nFrom nobody\n";
        let both = format!("{mail}{mail}");
        let list = split_mbox(both.as_bytes(), SplitOptions::default()).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].ends_with(b">From here\nFrom nobody\n"));
        assert!(split_mbox(b"hello\n", SplitOptions::default()).is_none());
        assert!(split_mbox(b"", SplitOptions::default()).is_none());
        assert_eq!(
            split_mbox(
                b"hello\n",
                SplitOptions {
                    allow_bare: true,
                    ..Default::default()
                }
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[test]
    fn subjects() {
        assert_eq!(clean_subject("Re: [PATCH] [foo] bar", Keep::Nothing), "bar");
        assert_eq!(
            clean_subject("Re: [PATCH] [foo] bar", Keep::Brackets),
            "[foo] bar"
        );
    }

    #[test]
    fn nothing_panics() {
        for text in [
            "=?",
            "From:\n",
            "=?a?q?=?=",
            "Content-Type: x; boundary=\"\"\n\n--\n",
            "\n\n",
            "Subject: [\n\n\u{e9}",
            "From: @\n\n",
        ] {
            let _ = read_mail(
                text.as_bytes(),
                &InfoOptions {
                    scissors: true,
                    message_id: true,
                    ..Default::default()
                },
            );
        }
    }
}
