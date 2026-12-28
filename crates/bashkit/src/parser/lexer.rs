//! Lexer for bash scripts
//!
//! Tokenizes input into a stream of tokens with source position tracking.

use crate::shared_sort::SharedSort as _;
use std::collections::VecDeque;

use super::span::{Position, Span};
use super::tokens::Token;

/// A token with its source location span.
#[derive(Debug, Clone, PartialEq)]
pub struct SpannedToken {
    pub token: Token,
    pub span: Span,
    /// Source text of a word token, only while raw capture is on (function
    /// bodies, for `type`/`declare -f` printing).
    pub raw: Option<String>,
    /// A word lexed with no quoting or escapes (only tracked while alias
    /// expansion is on): only such a word can name an alias.
    pub plain: bool,
    /// The word follows an alias whose value ends in a blank, so it is
    /// checked for alias expansion too (bash `alias e='echo '`).
    pub after_blank_alias: bool,
}

/// Maximum nesting depth for command substitution in the lexer.
/// THREAT[TM-DOS-044]: Prevents stack overflow from deeply nested $() patterns.
const DEFAULT_MAX_SUBST_DEPTH: usize = 50;

// Important decision: a word that starts quoted and continues with an
// unquoted expansion marks its quoted spans with the parser's quote-boundary
// markers (`\u{1e}`/`\u{1f}`), which `parse_word` turns into per-part
// quotedness (`Word::part_quoted`), so later unquoted continuations split
// without splitting the quoted prefix. No in-band marker survives into
// expansion, so data bytes like `\x01` stay data. Marker insertion is
// one-pass, never repeated String::insert, to avoid parser DoS.
const QUOTED_SEGMENT_START: char = '\u{1e}';
const QUOTED_SEGMENT_END: char = '\u{1f}';

/// Append one literal source character to word text, hiding the lexer's own
/// quote-boundary markers behind the NUL literal sentinel.
///
/// The markers are in-band: `parse_word` reads a bare `\u{1e}`/`\u{1f}` as a
/// quotedness boundary and consumes it. A marker byte that came from the
/// *script* is data, though — 0x1e/0x1f are ordinary record/unit separators in
/// real data, and `IFS=$'\x1f'` is a common idiom — so it has to reach
/// `parse_word` escaped, exactly as a single-quoted segment already does via
/// `push_literal_with_escaped_dollar`.
///
/// Unescaped, the byte was silently deleted from unquoted and double-quoted
/// text: `printf '[%s]' A<1f>B` printed `[AB]` where bash prints `[A<1f>B]`.
/// That also broke the fuzz harness' leak attribution, which compares a
/// builtin's stderr against the script that produced it — the script carried
/// `target/debug/<1f><1f><1f>deps/` and stderr the banned host path
/// `target/debug/deps/` (nightly fuzz `tomlq_fuzz`).
fn push_literal_char(word: &mut String, ch: char) {
    if matches!(ch, QUOTED_SEGMENT_START | QUOTED_SEGMENT_END) {
        word.push('\x00');
    }
    word.push(ch);
}

/// Whether `text`, read after `${`, is a whole parameter that an operator can
/// follow: a name, a number, a special character, with a subscript or `!`.
fn is_parameter(text: &str) -> bool {
    let text = match text.strip_prefix('!') {
        Some(rest) if !rest.is_empty() => rest,
        _ => text,
    };
    let name = match text.find('[') {
        Some(at) if text.ends_with(']') => &text[..at],
        _ => text,
    };
    let mut chars = name.chars();
    match chars.next() {
        Some('@' | '*' | '?' | '-' | '$' | '!') => chars.next().is_none(),
        Some(c) if c.is_ascii_digit() => chars.all(|c| c.is_ascii_digit()),
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

#[derive(Default)]
struct ContinuationFlags {
    has_unquoted_expansion: bool,
    /// A double-quoted continuation segment holds an expansion
    /// (`'a'"$1"`): the word must still be parsed, not kept literal.
    has_quoted_expansion: bool,
    has_unquoted_glob: bool,
    quoted_ranges: Vec<(usize, usize)>,
    error: Option<String>,
}

/// Bash parses a backquoted command when it runs, so a syntax error there
/// fails only that substitution (status 2), unlike `$(...)` which fails the
/// whole command at parse time. A body that does not parse becomes
/// `eval 'body'`, which reports the same error when (and only if) it runs.
///
/// THREAT[TM-DOS-024]: Skip recursive backtick checks (`skip_nested == true`)
/// and bound the probe parser's depth/fuel so nested escaped backticks cannot
/// trigger O(2^k) unbudgeted re-parsing inside the lexer.
fn defer_backtick_syntax_error(
    buf: &mut String,
    body_start: usize,
    max_depth: usize,
    skip_nested: bool,
) {
    if skip_nested {
        return;
    }
    let Some(body) = buf.get(body_start..) else {
        return;
    };
    if body.trim().is_empty() {
        return;
    }
    let mut probe = super::Parser::with_limits(body, max_depth, 10_000);
    probe.set_skip_backtick_defer(true);
    if probe.parse().is_ok() {
        return;
    }
    let deferred = format!("eval {}", super::raw::single_quote(body));
    buf.truncate(body_start);
    buf.push_str(&deferred);
}

/// Concrete (drop-free) type of [`Lexer::lookahead`], so borrows end early.
type Lookahead<'s, 'a> = std::iter::Peekable<
    std::iter::Chain<
        std::iter::Copied<std::collections::vec_deque::Iter<'s, char>>,
        std::iter::Peekable<std::str::Chars<'a>>,
    >,
>;

/// Lexer for bash scripts.
#[derive(Clone)]
pub struct Lexer<'a> {
    #[allow(dead_code)] // Stored for error reporting in future
    input: &'a str,
    /// Current position in the input
    position: Position,
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    /// Buffer for re-injected characters (e.g., rest-of-line after heredoc delimiter).
    /// Consumed before `chars`.
    reinject_buf: VecDeque<char>,
    /// Maximum allowed nesting depth for command substitution
    max_subst_depth: usize,
    /// Record each word token's source text (see [`SpannedToken::raw`]).
    /// Important decision: captured from consumed chars, not span offsets,
    /// so text re-injected after a heredoc body still maps to its own token.
    capture_raw: bool,
    raw_buf: String,
    /// The next word may be an assignment (it follows an operator, a
    /// reserved word or an assignment): `a[1 + 2]=x` keeps the blanks
    /// inside its subscript.
    spaced_subscript: bool,
    /// Alias expansion is on: word tokens record whether they are plain.
    track_plain: bool,
    /// How many characters at the front of `reinject_buf` are alias text.
    /// They do not move the source position (spans and `$LINENO` stay on
    /// the line that named the alias).
    alias_front: usize,
    /// Aliases whose text is still being read: name, the `alias_front`
    /// value under which that text is used up, and whether it ends in a blank.
    alias_stack: Vec<(String, usize, bool)>,
    /// A blank-ending alias was just used up: the next word is checked too.
    blank_alias_pending: bool,
    /// `!(` starts an extglob group. Off when the shell runs without
    /// `shopt -s extglob`: then `!(a && b)` is `!` and a subshell. The other
    /// groups (`@(`, `+(`, ...) always lex as patterns, where bash would
    /// report a syntax error instead.
    extglob_bang: bool,
    /// While the rest of a here-document's command line is re-read, the
    /// position walks that line again (spans and `$LINENO` stay on the
    /// source text); this is where the input resumes after the body.
    heredoc_resume: Option<Position>,
    /// True while lexing inside `defer_backtick_syntax_error`'s probe parser
    /// so nested backticks do not recursively spawn more probe parsers.
    in_backtick_check: bool,
    /// Reading a here-document body, where `$'...'` is plain text.
    here_doc: bool,
    /// Set where the input ran out inside a construct; see [`Self::unclosed`].
    unclosed: Option<&'static str>,
}

/// Error tokens for a construct the input ends in; the parser words them.
pub(super) const UNCLOSED_BACKTICK: &str = "unterminated backtick substitution";
pub(super) const UNCLOSED_PARAMETER: &str = "unterminated parameter expansion";
pub(super) const UNCLOSED_ARITHMETIC: &str = "unterminated arithmetic expansion";

impl<'a> Lexer<'a> {
    /// Create a new lexer for the given input.
    pub fn new(input: &'a str) -> Self {
        Self::with_max_subst_depth(input, DEFAULT_MAX_SUBST_DEPTH)
    }

    /// Create a new lexer with a custom max substitution nesting depth.
    /// THREAT[TM-DOS-044]: Limits recursion in read_command_subst_into().
    pub fn with_max_subst_depth(input: &'a str, max_depth: usize) -> Self {
        Self {
            input,
            position: Position::new(),
            chars: input.chars().peekable(),
            reinject_buf: VecDeque::new(),
            max_subst_depth: max_depth,
            capture_raw: false,
            raw_buf: String::new(),
            spaced_subscript: true,
            track_plain: false,
            alias_front: 0,
            alias_stack: Vec::new(),
            blank_alias_pending: false,
            extglob_bang: true,
            heredoc_resume: None,
            in_backtick_check: false,
            here_doc: false,
            unclosed: None,
        }
    }

    /// The input ended inside `what`: the token becomes an error. The first
    /// report is the innermost construct, which is the one bash names.
    fn unclosed(&mut self, what: &'static str) {
        self.unclosed.get_or_insert(what);
    }

    pub(super) fn set_skip_backtick_defer(&mut self, skip: bool) {
        self.in_backtick_check = skip;
    }

    pub(super) fn skip_backtick_defer(&self) -> bool {
        self.in_backtick_check
    }

    /// Move the line count forward by `by` (for input embedded at a later line).
    pub(crate) fn shift_lines(&mut self, by: usize) {
        self.position.line += by;
    }

    /// Get the current position in the input.
    pub fn position(&self) -> Position {
        self.position
    }

    /// Get the next token from the input (without span info).
    pub fn next_token(&mut self) -> Option<Token> {
        self.skip_whitespace();
        self.next_token_inner()
    }

    /// Put `ch` (just read, not a newline) back in front of the remaining
    /// input; the position moves back so it is not counted twice.
    pub fn unread_char(&mut self, ch: char) {
        if ch != '\n' {
            self.position.offset = self.position.offset.saturating_sub(ch.len_utf8());
            self.position.column = self.position.column.saturating_sub(1).max(1);
        }
        self.reinject_buf.push_front(ch);
    }

    fn peek_char(&mut self) -> Option<char> {
        if let Some(&ch) = self.reinject_buf.front() {
            Some(ch)
        } else {
            self.chars.peek().copied()
        }
    }

    fn advance(&mut self) -> Option<char> {
        let mut from_alias = false;
        let reinjected = !self.reinject_buf.is_empty();
        let ch = if reinjected {
            if self.alias_front > 0 {
                self.alias_front -= 1;
                from_alias = true;
            }
            self.reinject_buf.pop_front()
        } else {
            self.chars.next()
        };
        if let Some(c) = ch {
            if from_alias {
                self.finish_used_aliases();
            } else {
                self.position.advance(c);
            }
            // The re-read rest of a here-document's command line is used
            // up: continue at the input after the body.
            if reinjected
                && self.reinject_buf.is_empty()
                && let Some(resume) = self.heredoc_resume.take()
            {
                self.position = resume;
            }
            if self.capture_raw || self.track_plain {
                self.raw_buf.push(c);
            }
        }
        ch
    }

    /// Whether `!(` starts an extglob group (`shopt -s extglob`).
    pub(crate) fn set_extglob_bang(&mut self, on: bool) {
        self.extglob_bang = on;
    }

    pub(crate) fn extglob_bang(&self) -> bool {
        self.extglob_bang
    }

    /// Turn on plain-word tracking (alias expansion is on).
    pub(crate) fn set_track_plain(&mut self, on: bool) {
        self.track_plain = on;
    }

    /// Whether alias `name` is being expanded now (its text is still being
    /// read): bash never expands an alias inside its own text.
    pub(crate) fn alias_active(&self, name: &str) -> bool {
        self.alias_stack
            .iter()
            .any(|(n, end, _)| n == name && self.alias_front > *end)
    }

    /// Read `text`, the value of alias `name`, before the rest of the input.
    pub(crate) fn push_alias(&mut self, name: &str, text: &str) {
        let end = self.alias_front;
        let blank = text.ends_with([' ', '\t']);
        // bash checks the first word of a blank-ending value as well as the
        // word after it (`alias eye2='eye1 '`).
        self.blank_alias_pending |= blank;
        let mut n = 0;
        for ch in text.chars().rev() {
            self.reinject_buf.push_front(ch);
            n += 1;
        }
        self.alias_front += n;
        self.alias_stack.push((name.to_string(), end, blank));
        // An empty value is used up at once.
        self.finish_used_aliases();
    }

    /// Pop aliases whose text is fully read; a blank-ending one makes the
    /// next word an alias candidate.
    fn finish_used_aliases(&mut self) {
        while let Some((_, end, blank)) = self.alias_stack.last() {
            if self.alias_front > *end {
                break;
            }
            if *blank {
                self.blank_alias_pending = true;
            }
            self.alias_stack.pop();
        }
    }

    /// Hand back alias text not read yet (a here-document body comes from
    /// the input, never from the alias: bash reads the rest of the alias
    /// as commands after the body).
    fn detach_alias_text(&mut self) -> Vec<char> {
        let n = self.alias_front.min(self.reinject_buf.len());
        if n == 0 {
            return Vec::new();
        }
        let mut text: Vec<char> = self.reinject_buf.drain(..n).collect();
        self.alias_front = 0;
        self.alias_stack.clear();
        // The rest of the input line follows the alias text too; the body
        // starts on the next input line.
        while let Some(ch) = self.advance() {
            text.push(ch);
            if ch == '\n' {
                break;
            }
        }
        text
    }

    /// Upcoming characters without consuming them: re-injected text first
    /// (the rest of a heredoc line), then the input.
    fn lookahead(&self) -> Lookahead<'_, 'a> {
        self.reinject_buf
            .iter()
            .copied()
            .chain(self.chars.clone())
            .peekable()
    }

    /// After `w`, is the next word still in assignment position? Yes after
    /// a reserved word or an assignment word (`a=1 b[1 + 2]=x`).
    fn keeps_assignment_position(w: &str) -> bool {
        if matches!(
            w,
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "time"
        ) {
            return true;
        }
        let Some(eq) = w.find('=') else {
            return false;
        };
        let lhs = w[..eq].strip_suffix('+').unwrap_or(&w[..eq]);
        let name = match lhs.find('[') {
            Some(open) if lhs.ends_with(']') => &lhs[..open],
            Some(_) => return false,
            None => lhs,
        };
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    /// `word` is `name[` with the subscript still open, and the input
    /// ahead closes it on this line followed by `=` or `+=`: bash reads
    /// `a[1 + 2]=x` and `a[5&3]=x` as one assignment word, blanks and
    /// operator characters included.
    fn spaced_subscript_continues(&self, word: &str) -> bool {
        let mut depth = Self::open_subscript_depth(word);
        if depth <= 0 {
            return false;
        }
        let mut ahead = self.lookahead();
        let mut quote: Option<char> = None;
        // Bounded scan: a subscript is short; never walk the whole script.
        for _ in 0..4096 {
            let Some(c) = ahead.next() else {
                return false;
            };
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    ahead.next();
                }
                '\n' | ';' => return false,
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return match ahead.next() {
                            Some('=') => true,
                            Some('+') => ahead.next() == Some('='),
                            _ => false,
                        };
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Unclosed `[` count of a word that starts `name[`; 0 otherwise.
    fn open_subscript_depth(word: &str) -> i32 {
        let Some(open) = word.find('[') else {
            return 0;
        };
        let mut chars = word[..open].chars();
        if !chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return 0;
        }
        let mut depth = 0i32;
        for c in word[open..].chars() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
        }
        depth
    }

    /// Whether word-token source capture is on.
    pub fn capture_raw(&self) -> bool {
        self.capture_raw
    }

    /// Turn word-token source capture on or off.
    pub fn set_capture_raw(&mut self, on: bool) {
        self.capture_raw = on;
    }

    /// Get the next token with its source span.
    pub fn next_spanned_token(&mut self) -> Option<SpannedToken> {
        self.skip_whitespace();
        let start = self.position;
        self.raw_buf.clear();
        let after_blank_alias = std::mem::take(&mut self.blank_alias_pending);
        let mut token = self.next_token_inner()?;
        if let Some(what) = self.unclosed.take()
            // An open `"` around it is what bash misses first, except for
            // a backquote.
            && (what == UNCLOSED_BACKTICK || !matches!(token, Token::Error(_)))
        {
            token = Token::Error(what.to_string());
        }
        // A word is lexed in assignment position after an operator, a
        // reserved word or another assignment, never after a command name.
        self.spaced_subscript = match &token {
            Token::Word(w)
            | Token::LiteralWord(w)
            | Token::QuotedWord(w)
            | Token::QuotedGlobWord(w) => Self::keeps_assignment_position(w),
            _ => true,
        };
        let end = self.position;
        let plain = self.track_plain && matches!(&token, Token::Word(w) if *w == self.raw_buf);
        let raw = (self.capture_raw
            && matches!(
                token,
                Token::Word(_)
                    | Token::LiteralWord(_)
                    | Token::QuotedWord(_)
                    | Token::QuotedGlobWord(_)
            ))
        .then(|| std::mem::take(&mut self.raw_buf));
        Some(SpannedToken {
            token,
            span: Span::from_positions(start, end),
            raw,
            plain,
            after_blank_alias,
        })
    }

    /// Internal: get next token without recording position (called after whitespace skip)
    fn next_token_inner(&mut self) -> Option<Token> {
        let ch = self.peek_char()?;

        match ch {
            '\n' => {
                self.advance();
                Some(Token::Newline)
            }
            ';' => {
                self.advance();
                if self.peek_char() == Some(';') {
                    self.advance();
                    if self.peek_char() == Some('&') {
                        self.advance();
                        Some(Token::DoubleSemiAmp) // ;;&
                    } else {
                        Some(Token::DoubleSemicolon) // ;;
                    }
                } else if self.peek_char() == Some('&') {
                    self.advance();
                    Some(Token::SemiAmp) // ;&
                } else {
                    Some(Token::Semicolon)
                }
            }
            '|' => {
                self.advance();
                if self.peek_char() == Some('|') {
                    self.advance();
                    Some(Token::Or)
                } else if self.peek_char() == Some('&') {
                    self.advance();
                    Some(Token::PipeBoth)
                } else {
                    Some(Token::Pipe)
                }
            }
            '&' => {
                self.advance();
                if self.peek_char() == Some('&') {
                    self.advance();
                    Some(Token::And)
                } else if self.peek_char() == Some('>') {
                    self.advance();
                    if self.peek_char() == Some('>') {
                        self.advance();
                        Some(Token::RedirectBothAppend)
                    } else {
                        Some(Token::RedirectBoth)
                    }
                } else {
                    Some(Token::Background)
                }
            }
            '>' => {
                self.advance();
                if self.peek_char() == Some('>') {
                    self.advance();
                    Some(Token::RedirectAppend)
                } else if self.peek_char() == Some('|') {
                    self.advance();
                    Some(Token::Clobber)
                } else if self.peek_char() == Some('(') {
                    self.advance();
                    Some(Token::ProcessSubOut)
                } else if self.peek_char() == Some('&') {
                    self.advance();
                    Some(Token::DupOutput)
                } else {
                    Some(Token::RedirectOut)
                }
            }
            '<' => {
                self.advance();
                if self.peek_char() == Some('<') {
                    self.advance();
                    if self.peek_char() == Some('<') {
                        self.advance();
                        Some(Token::HereString)
                    } else if self.peek_char() == Some('-') {
                        self.advance();
                        Some(Token::HereDocStrip)
                    } else {
                        Some(Token::HereDoc)
                    }
                } else if self.peek_char() == Some('(') {
                    self.advance();
                    Some(Token::ProcessSubIn)
                } else if self.peek_char() == Some('&') {
                    self.advance();
                    Some(Token::DupInput)
                } else if self.peek_char() == Some('>') {
                    self.advance();
                    Some(Token::RedirectReadWrite)
                } else {
                    Some(Token::RedirectIn)
                }
            }
            '(' => {
                self.advance();
                if self.peek_char() == Some('(') {
                    self.advance();
                    Some(Token::DoubleLeftParen)
                } else {
                    Some(Token::LeftParen)
                }
            }
            ')' => {
                self.advance();
                if self.peek_char() == Some(')') {
                    self.advance();
                    Some(Token::DoubleRightParen)
                } else {
                    Some(Token::RightParen)
                }
            }
            '{' => {
                // Look ahead to see if this is a brace expansion like {a,b,c} or {1..5}
                // vs a brace group like { cmd; }
                // Note: { must be followed by space/newline to be a brace group
                if self.is_brace_group_start() {
                    self.advance();
                    Some(Token::LeftBrace)
                } else {
                    // Any other `{` starts an ordinary word: braces are plain
                    // word characters to the lexer, and brace expansion runs
                    // on the parsed word (quotes and `$` handled as usual).
                    self.read_word()
                }
            }
            '}' => {
                // `}` closes a brace group only as a standalone word, the way
                // `{ cmd; }` writes it. Anything glued to it is an ordinary
                // word: bash runs `}b` as a command named `}b`, and echoes
                // `}b` as an argument.
                let stands_alone = self.right_brace_stands_alone();
                self.advance();
                if stands_alone {
                    Some(Token::RightBrace)
                } else {
                    // `read_word_starting_with` seeds the word with the prefix
                    // and reads from the cursor, so `}` must already be consumed.
                    self.read_word_starting_with("}")
                }
            }
            '[' => {
                self.advance();
                // `[[` is the keyword only as a whole word; `[[:digit:]]*` is
                // a glob bracket expression.
                let mut lookahead = self.lookahead();
                let keyword = lookahead.next() == Some('[')
                    && matches!(
                        lookahead.next(),
                        None | Some(' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')')
                    );
                if keyword {
                    self.advance();
                    Some(Token::DoubleLeftBracket)
                } else {
                    // [ could be the test command OR a glob bracket expression
                    // If followed by non-whitespace, treat as start of bracket expression
                    // e.g., [abc] is a glob pattern, [ -f file ] is test command
                    // But ["$*"] or ['text'] are NOT glob — they are literal [ + quoted word
                    match self.peek_char() {
                        Some(' ') | Some('\t') | Some('\n') | None => {
                            // Followed by whitespace or EOF - it's the test command
                            Some(Token::Word("[".to_string()))
                        }
                        Some('"') | Some('\'') | Some('$') => {
                            // [ followed by quote/expansion — treat as part of a regular word.
                            // Push [ back and read the entire word normally.
                            self.read_word_starting_with("[")
                        }
                        _ => {
                            // A backslash inside the brackets is quoting
                            // (`[\\]_` is the pattern `[\]` then `_`): read
                            // it as an ordinary word, which removes quotes.
                            let mut ahead = self.lookahead();
                            let escaped = loop {
                                match ahead.next() {
                                    Some('\\') => break true,
                                    None | Some(']' | ' ' | '\t' | '\n') => break false,
                                    _ => {}
                                }
                            };
                            if escaped {
                                self.read_word_from("[".to_string())
                            } else {
                                // Part of a glob bracket expression [abc], read the whole thing
                                self.read_bracket_word()
                            }
                        }
                    }
                }
            }
            ']' => {
                // `]]` closes `[[` only as a whole word; `]]x` and `]x` are
                // ordinary words, like bash.
                let ends_word = |c: Option<char>| {
                    matches!(
                        c,
                        None | Some(' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>')
                    )
                };
                self.advance();
                let mut ahead = self.lookahead();
                let double = ahead.next() == Some(']') && ends_word(ahead.next());
                if double {
                    self.advance();
                    Some(Token::DoubleRightBracket)
                } else if ends_word(self.peek_char()) {
                    Some(Token::Word("]".to_string()))
                } else {
                    self.read_word_starting_with("]")
                }
            }
            '\'' => self.read_single_quoted_string(),
            '"' => self.read_double_quoted_string(),
            '#' => {
                // Comment - skip to end of line
                self.skip_comment();
                self.next_token_inner()
            }
            // Handle file descriptor redirects like 2> or 2>&1
            '0'..='9' => self.read_word_or_fd_redirect(),
            _ => self.read_word(),
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.peek_char() {
            if ch == ' ' || ch == '\t' {
                self.advance();
            } else if ch == '\\' {
                // Check for backslash-newline (line continuation) between tokens
                let mut lookahead = self.lookahead();
                lookahead.next(); // skip backslash
                if lookahead.next() == Some('\n') {
                    self.advance(); // consume backslash
                    self.advance(); // consume newline
                } else {
                    break;
                }
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        while let Some(ch) = self.peek_char() {
            if ch == '\n' {
                break;
            }
            self.advance();
        }
    }

    /// Check if this is a file descriptor redirect (e.g., 2>, 2>>, 2>&1,
    /// 10>file, 3<<<word, 4<>file) or just a regular word starting with a
    /// digit. Bash accepts any decimal fd number; more than
    /// `MAX_FD_PREFIX_DIGITS` digits (out of `int` range) is a plain word.
    fn read_word_or_fd_redirect(&mut self) -> Option<Token> {
        const MAX_FD_PREFIX_DIGITS: usize = 9;
        // Only the digits plus a 3-char redirect operator (e.g. "<<<", ">>")
        // matter, so bound the lookahead: collecting all remaining input here
        // made every digit-initial word O(n) and the whole lex O(n^2)
        // (TM-DOS-024).
        let input_remaining: String = self.lookahead().take(MAX_FD_PREFIX_DIGITS + 4).collect();
        let ndigits = input_remaining
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if ndigits == 0 || ndigits > MAX_FD_PREFIX_DIGITS {
            return self.read_word();
        }
        let Ok(fd) = input_remaining[..ndigits].parse::<i32>() else {
            return self.read_word();
        };
        let rest = &input_remaining[ndigits..];
        // Consume the fd digits plus `op_len` operator chars.
        let consume = |lexer: &mut Self, op_len: usize| {
            for _ in 0..ndigits + op_len {
                lexer.advance();
            }
        };

        if rest.starts_with("<(") || rest.starts_with(">(") {
            // `2<(cmd)`: a word touching a process substitution, as bash.
            return self.read_word();
        } else if rest.starts_with(">>") {
            // N>> - append redirect with fd
            consume(self, 2);
            return Some(Token::RedirectFdAppend(fd));
        } else if rest.starts_with(">&") {
            // N>&M - duplicate fd
            consume(self, 2);

            // `N>&M-` moves M: leave `M-` to be read as the target word.
            let digits = self.lookahead().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 && self.lookahead().nth(digits) == Some('-') {
                return Some(Token::DupFdWord(fd));
            }

            // Read the target fd number or '-'
            let mut target_str = String::new();
            while let Some(c) = self.peek_char() {
                if c.is_ascii_digit() || c == '-' {
                    target_str.push(c);
                    self.advance();
                    if c == '-' {
                        break;
                    }
                } else {
                    break;
                }
            }

            if target_str == "-" {
                return Some(Token::DupFdCloseOut(fd));
            }
            if target_str.is_empty() {
                // `N>&word`: a descriptor, `-` or (for fd 1) a file, known
                // only once the word is expanded.
                return Some(Token::DupFdWord(fd));
            }

            let target_fd: i32 = target_str.parse().unwrap_or(1);
            return Some(Token::DupFd(fd, target_fd));
        } else if rest.starts_with('>') {
            // N> - redirect with fd
            consume(self, 1);
            return Some(Token::RedirectFd(fd));
        } else if rest.starts_with("<&") {
            // N<&M or N<&- - duplicate input fd
            consume(self, 2);

            // `N<&$fd`, and `N<&M-` (moves M): the word is read later.
            let digits = self.lookahead().take_while(|c| c.is_ascii_digit()).count();
            let next = self.lookahead().nth(digits);
            if (digits == 0) != (next == Some('-')) {
                return Some(Token::DupFdInWord(fd));
            }

            // Read the target fd number or '-'
            let mut target_str = String::new();
            while let Some(c) = self.peek_char() {
                if c.is_ascii_digit() || c == '-' {
                    target_str.push(c);
                    self.advance();
                    if c == '-' {
                        break;
                    }
                } else {
                    break;
                }
            }

            if target_str == "-" {
                return Some(Token::DupFdClose(fd));
            }
            let target_fd: i32 = target_str.parse().unwrap_or(0);
            return Some(Token::DupFdIn(fd, target_fd));
        } else if rest.starts_with("<<<") {
            // N<<<word - here string on fd N
            consume(self, 3);
            return Some(Token::HereStringFd(fd));
        } else if rest.starts_with("<<") {
            // N<<EOF / N<<-EOF - here document on fd N
            consume(self, 2);
            let strip = self.peek_char() == Some('-');
            if strip {
                self.advance();
            }
            return Some(Token::HereDocFd(fd, strip));
        } else if rest.starts_with("<>") {
            // N<>file - open file read-write on fd N
            consume(self, 2);
            return Some(Token::RedirectFdReadWrite(fd));
        } else if rest.starts_with('<') {
            // N< - input redirect with fd
            consume(self, 1);
            return Some(Token::RedirectFdIn(fd));
        }

        // Not a fd redirect pattern, read as regular word
        self.read_word()
    }

    /// Consume a backtick command substitution at the cursor and append it
    /// to `word` as `$(cmd)`.
    fn read_backtick_into(&mut self, word: &mut String) -> Result<(), String> {
        self.advance(); // consume opening `
        word.push_str("$(");
        // `` `(cmd)` `` must not read as `$((`.
        if self.peek_char() == Some('(') {
            word.push(' ');
        }
        let body_start = word.len();
        let mut closed = false;
        while let Some(c) = self.peek_char() {
            if c == '`' {
                self.advance(); // consume closing `
                closed = true;
                break;
            }
            if c == '\\' {
                // In backticks, backslash only escapes $, `, \, newline
                self.advance();
                if let Some(next) = self.peek_char() {
                    if matches!(next, '$' | '`' | '\\' | '\n') {
                        word.push(next);
                        self.advance();
                    } else {
                        word.push('\\');
                        word.push(next);
                        self.advance();
                    }
                }
            } else {
                word.push(c);
                self.advance();
            }
        }
        if !closed {
            return Err(UNCLOSED_BACKTICK.to_string());
        }
        defer_backtick_syntax_error(
            word,
            body_start,
            self.max_subst_depth,
            self.in_backtick_check,
        );
        word.push(')');
        Ok(())
    }

    fn read_word_starting_with(&mut self, prefix: &str) -> Option<Token> {
        let mut word = prefix.to_string();
        let mut has_quoted_expansion = false;
        // Use the same logic as read_word but with pre-seeded content
        while let Some(ch) = self.peek_char() {
            if ch == '"' || ch == '\'' {
                // Word already has content (the prefix) — concatenate the quoted segment
                let quote_char = ch;
                self.advance();
                let mut closed = false;
                if quote_char == '"' {
                    word.push('\u{1e}');
                }
                while let Some(c) = self.peek_char() {
                    if c == quote_char {
                        self.advance();
                        closed = true;
                        break;
                    }
                    if c == '\\' && quote_char == '"' {
                        self.advance();
                        if let Some(next) = self.peek_char() {
                            match next {
                                '\n' => {
                                    self.advance();
                                }
                                '$' => {
                                    // Use NUL sentinel so parse_word() treats this
                                    // as a literal '$' rather than a variable expansion.
                                    word.push('\x00');
                                    word.push('$');
                                    self.advance();
                                }
                                '"' | '\\' | '`' => {
                                    word.push(next);
                                    self.advance();
                                }
                                _ => {
                                    word.push('\\');
                                    push_literal_char(&mut word, next);
                                    self.advance();
                                }
                            }
                            continue;
                        }
                    }
                    // Track quoted expansions for IFS-split suppression
                    if c == '$' && quote_char == '"' {
                        self.advance();
                        if self.take_dquote_dollar(&mut word) {
                            has_quoted_expansion = true;
                            continue;
                        }
                        if self.peek_char().is_some_and(|nc| {
                            nc.is_ascii_alphanumeric()
                                || nc == '_'
                                || matches!(nc, '{' | '(' | '?' | '#' | '@' | '*' | '!' | '$' | '-')
                        }) {
                            has_quoted_expansion = true;
                        }
                        // Read `$(...)`/`${...}` whole so quotes inside them
                        // keep their own meaning.
                        if self.peek_char() == Some('(') {
                            word.push('(');
                            self.advance();
                            self.read_command_subst_into(&mut word);
                        } else if self.peek_char() == Some('{') {
                            word.push('{');
                            self.advance();
                            if let Err(msg) = self.read_param_expansion_into(&mut word) {
                                return Some(Token::Error(msg));
                            }
                        }
                        continue;
                    }
                    if quote_char == '\'' && c == '$' {
                        // Preserve literal '$' semantics from single-quoted
                        // segments when concatenated into an existing word
                        // (e.g. foo'$(id)' or VAR='${HOME}').
                        word.push('\x00');
                    }
                    // A marker byte is data inside either quote kind.
                    push_literal_char(&mut word, c);
                    self.advance();
                }
                if !closed {
                    return Some(Token::Error(format!(
                        "unterminated {} quote",
                        if quote_char == '\'' {
                            "single"
                        } else {
                            "double"
                        }
                    )));
                }
                if quote_char == '"' {
                    word.push('\u{1f}');
                }
                continue;
            } else if ch == '$' {
                word.push(ch);
                self.advance();
                // Read variable/expansion following $
                if let Some(nc) = self.peek_char() {
                    if nc == '{' {
                        word.push(nc);
                        self.advance();
                        if let Err(e) = self.read_unquoted_param_body(&mut word) {
                            return Some(Token::Error(e));
                        }
                    } else if nc == '(' {
                        word.push(nc);
                        self.advance();
                        let (open, close) = ('(', ')');
                        let mut depth = 1;
                        while let Some(bc) = self.peek_char() {
                            word.push(bc);
                            self.advance();
                            if bc == open {
                                depth += 1;
                            } else if bc == close {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                        }
                    } else if nc.is_ascii_alphanumeric()
                        || nc == '_'
                        || matches!(nc, '?' | '#' | '@' | '*' | '!' | '$' | '-')
                    {
                        word.push(nc);
                        self.advance();
                        if nc.is_ascii_alphabetic() || nc == '_' {
                            while let Some(vc) = self.peek_char() {
                                if vc.is_ascii_alphanumeric() || vc == '_' {
                                    word.push(vc);
                                    self.advance();
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
                continue;
            } else if ch == '`' {
                if let Err(e) = self.read_backtick_into(&mut word) {
                    return Some(Token::Error(e));
                }
            } else if self.is_word_char(ch) || matches!(ch, ']' | '{' | '}') {
                // `}` included for the same reason as in `read_word`: it is a
                // reserved word, not a metacharacter, so it stays inside the
                // word unless it stands alone (`echo }}` prints `}}`). `{`
                // keeps a brace tail in the word (`[k]="v"{1,2}`).
                push_literal_char(&mut word, ch);
                self.advance();
            } else {
                break;
            }
        }
        if has_quoted_expansion {
            Some(Token::QuotedWord(word))
        } else {
            Some(Token::Word(word))
        }
    }

    fn read_word(&mut self) -> Option<Token> {
        self.read_word_from(String::new())
    }

    /// `read_word` with `word` already holding unquoted text (a `[`).
    fn read_word_from(&mut self, mut word: String) -> Option<Token> {
        // Track whether any double-quoted segment contained a variable/command
        // expansion.  When true the whole token is promoted to QuotedWord so
        // the interpreter suppresses IFS field splitting — matching POSIX
        // behaviour for words like  +"$fmt"  or  prefix"$var"suffix.
        let mut has_quoted_expansion = false;
        // Track whether any glob metacharacter (*, ?, [) appears in an
        // unquoted portion of the word.  When both `has_quoted_expansion` and
        // this flag are true, the word needs IFS-splitting suppression (quoted)
        // *and* glob expansion on the unquoted portion — e.g. `"$var"*.ext`.
        let mut has_unquoted_glob = word.contains(['*', '?', '[']);
        // Byte ranges of quoted or backslash-escaped text, and whether an
        // unquoted `$`/backtick expansion appears. Together they decide how
        // quoted glob characters stay literal (see the end of this function).
        let mut quoted_ranges: Vec<(usize, usize)> = Vec::new();
        let mut has_unquoted_expansion = false;
        // An extglob group held quoted or escaped text, kept as `\x`: the
        // word must drop those escapes when it matches nothing.
        let mut extglob_escaped = false;
        // A blank inside `name[...]` was checked to close with `]=` ahead.
        let mut spaced_ok = false;

        while let Some(ch) = self.peek_char() {
            // Handle quoted strings within words (e.g., a="Hello" or VAR="value")
            // This handles the case where a word like `a=` is followed by a quoted string
            if ch == '"' || ch == '\'' {
                if word.is_empty() {
                    // Start of a new token — let the main tokenizer handle quotes
                    break;
                }
                // Word already has content — concatenate the quoted segment
                // This handles: VAR="val", date +"%Y", echo foo"bar"
                let quote_char = ch;
                self.advance(); // consume opening quote
                let mut closed = false;
                // Both quote kinds mark their span, so the quoted text is
                // never IFS-split (`$x'a b'`) and an empty pair still makes
                // a field (`$x""`).
                word.push('\u{1e}');
                let seg_start = word.len();
                while let Some(c) = self.peek_char() {
                    if c == quote_char {
                        self.advance(); // consume closing quote
                        closed = true;
                        break;
                    }
                    if c == '\\' && quote_char == '"' {
                        self.advance();
                        if let Some(next) = self.peek_char() {
                            match next {
                                '\n' => {
                                    // \<newline> is line continuation: discard both
                                    self.advance();
                                }
                                '$' => {
                                    // Use NUL sentinel so parse_word() treats this
                                    // as a literal '$' rather than a variable expansion.
                                    word.push('\x00');
                                    word.push('$');
                                    self.advance();
                                }
                                '"' | '\\' | '`' => {
                                    word.push(next);
                                    self.advance();
                                }
                                _ => {
                                    word.push('\\');
                                    push_literal_char(&mut word, next);
                                    self.advance();
                                }
                            }
                            continue;
                        }
                    }
                    // Handle $(...) inside double-quoted word segments
                    // to preserve single-quoted strings within command substitutions
                    if c == '$' && quote_char == '"' {
                        self.advance();
                        if self.take_dquote_dollar(&mut word) {
                            has_quoted_expansion = true;
                            continue;
                        }
                        // Mark that this word contains a quoted expansion so IFS
                        // splitting is suppressed (e.g. +"$fmt" stays one field).
                        if self.peek_char().is_some_and(|nc| {
                            nc.is_ascii_alphanumeric()
                                || nc == '_'
                                || matches!(nc, '{' | '(' | '?' | '#' | '@' | '*' | '!' | '$' | '-')
                        }) {
                            has_quoted_expansion = true;
                        }
                        if self.peek_char() == Some('(') {
                            word.push('(');
                            self.advance();
                            self.read_command_subst_into(&mut word);
                            continue;
                        }
                        if self.peek_char() == Some('{') {
                            // `${...}` body in double-quote context, so a
                            // `$'...'` operand inside it stays ANSI-C quoting.
                            word.push('{');
                            self.advance();
                            if let Err(msg) = self.read_param_expansion_into(&mut word) {
                                return Some(Token::Error(msg));
                            }
                        }
                        continue;
                    }
                    if quote_char == '\'' && c == '$' {
                        // Preserve literal '$' semantics from single-quoted
                        // segments when concatenated into an existing word
                        // (e.g. foo'$(id)' or VAR='${HOME}').
                        word.push('\x00');
                    }
                    // A marker byte is data inside either quote kind.
                    push_literal_char(&mut word, c);
                    self.advance();
                }
                if !closed {
                    return Some(Token::Error(format!(
                        "unterminated {} quote",
                        if quote_char == '\'' {
                            "single"
                        } else {
                            "double"
                        }
                    )));
                }
                quoted_ranges.push((seg_start, word.len()));
                word.push('\u{1f}');
                continue;
            } else if ch == '$' {
                // Handle variable references and command substitution
                self.advance();

                // $'...' — ANSI-C quoting: resolve escapes at parse time
                if self.peek_char() == Some('\'') {
                    self.advance(); // consume opening '
                    word.push('\u{1e}');
                    let (content, closed) = self.read_dollar_single_quoted_content();
                    if !closed {
                        return Some(Token::Error("unterminated single quote".to_string()));
                    }
                    let seg_start = word.len();
                    Self::push_literal_with_escaped_dollar(&mut word, &content);
                    quoted_ranges.push((seg_start, word.len()));
                    word.push('\u{1f}');
                    // ANSI-C quotes are single-quote semantics: quoted context.
                    has_quoted_expansion = true;
                    continue;
                }

                // $"..." — locale translation synonym, treated like "..."
                if self.peek_char() == Some('"') {
                    self.advance(); // consume opening "
                    // Locale quotes are double-quote semantics: quoted context.
                    has_quoted_expansion = true;
                    word.push('\u{1e}');
                    let seg_start = word.len();
                    let mut closed = false;
                    while let Some(c) = self.peek_char() {
                        if c == '"' {
                            self.advance();
                            closed = true;
                            break;
                        }
                        if c == '\\' {
                            self.advance();
                            if let Some(next) = self.peek_char() {
                                match next {
                                    '\n' => {
                                        self.advance();
                                    }
                                    '$' => {
                                        word.push('\x00');
                                        word.push('$');
                                        self.advance();
                                    }
                                    '"' | '\\' | '`' => {
                                        word.push(next);
                                        self.advance();
                                    }
                                    _ => {
                                        word.push('\\');
                                        push_literal_char(&mut word, next);
                                        self.advance();
                                    }
                                }
                                continue;
                            }
                        }
                        if c == '$' {
                            self.advance();
                            if self.take_dquote_dollar(&mut word) {
                                continue;
                            }
                            // As in `"..."`: read `$(...)`/`${...}` whole so
                            // quotes inside them keep their own meaning.
                            if self.peek_char() == Some('(') {
                                word.push('(');
                                self.advance();
                                self.read_command_subst_into(&mut word);
                            } else if self.peek_char() == Some('{') {
                                word.push('{');
                                self.advance();
                                if let Err(msg) = self.read_param_expansion_into(&mut word) {
                                    return Some(Token::Error(msg));
                                }
                            }
                            continue;
                        }
                        // A marker byte is data here too (#3231).
                        push_literal_char(&mut word, c);
                        self.advance();
                    }
                    if !closed {
                        return Some(Token::Error("unterminated double quote".to_string()));
                    }
                    quoted_ranges.push((seg_start, word.len()));
                    word.push('\u{1f}');
                    continue;
                }

                has_unquoted_expansion = true;
                word.push(ch); // push the '$'

                // Check for $( - command substitution or arithmetic
                if self.peek_char() == Some('(') {
                    word.push('(');
                    self.advance();

                    // Check for $(( - arithmetic expansion
                    if self.peek_char() == Some('(') {
                        let inner_open = word.len();
                        word.push('(');
                        self.advance();
                        // Read until ))
                        let mut depth = 2;
                        let mut subshell = false;
                        while let Some(c) = self.peek_char() {
                            word.push(c);
                            self.advance();
                            if c == '(' {
                                depth += 1;
                            } else if c == ')' {
                                depth -= 1;
                                if depth == 1 && !subshell && self.peek_char() != Some(')') {
                                    // `$(( cmd ) )`: the inner `(` closes
                                    // alone, so this is `$( (cmd) )`, a
                                    // command substitution of a subshell
                                    // (bash reads it the same way).
                                    word.insert(inner_open, ' ');
                                    subshell = true;
                                }
                                if depth == 0 {
                                    break;
                                }
                            }
                        }
                        if depth != 0 {
                            self.unclosed(UNCLOSED_ARITHMETIC);
                        }
                    } else {
                        // Quote/heredoc-aware end of the body (see subst_scan).
                        // Nesting depth is bounded where bodies are parsed
                        // (parser max_depth) and run (max_subst_depth).
                        if !self.read_command_subst_body(&mut word) {
                            return Some(Token::Error(
                                "unterminated command substitution".to_string(),
                            ));
                        }
                    }
                } else if self.peek_char() == Some('[') {
                    // `$[expr]`: bash's old synonym for `$((expr))`.
                    self.read_dollar_bracket_arith(&mut word);
                } else if self.peek_char() == Some('{') {
                    // ${VAR} format — track nested braces so ${a[${#b[@]}]}
                    // doesn't stop at the inner }.
                    word.push('{');
                    self.advance();
                    if let Err(e) = self.read_unquoted_param_body(&mut word) {
                        return Some(Token::Error(e));
                    }
                } else {
                    // Check for special single-character variables ($?, $#, $@, $*, $!, $$, $-, $0-$9)
                    if let Some(c) = self.peek_char() {
                        if matches!(c, '?' | '#' | '@' | '*' | '!' | '$' | '-')
                            || c.is_ascii_digit()
                        {
                            word.push(c);
                            self.advance();
                        } else {
                            // Read variable name (alphanumeric + _)
                            while let Some(c) = self.peek_char() {
                                if c.is_ascii_alphanumeric() || c == '_' {
                                    word.push(c);
                                    self.advance();
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
            } else if ch == '{' {
                // Brace expansion pattern - include entire {...} in word.
                // Counts as unquoted glob syntax: a word mixing it with quoted
                // text (`a{1,2}"*"`) must still reach brace expansion.
                has_unquoted_glob = true;
                word.push(ch);
                self.advance();
            } else if ch == '`' {
                // Backtick command substitution: convert `cmd` to $(cmd)
                has_unquoted_expansion = true;
                if let Err(e) = self.read_backtick_into(&mut word) {
                    return Some(Token::Error(e));
                }
            } else if ch == '\\' {
                self.advance();
                if let Some(next) = self.peek_char() {
                    if next == '\n' {
                        // Line continuation: skip backslash + newline
                        self.advance();
                    } else {
                        // Escaped character: backslash quotes the next char
                        // (quote removal — only the literal char survives).
                        // `\$` and `\`` must stay literal through parse_word, so
                        // they carry the NUL sentinel like quoted `\$` does.
                        // `\~` likewise must not tilde-expand.
                        if matches!(next, '$' | '`' | '~') {
                            word.push('\x00');
                        }
                        if Self::is_glob_escape_char(next) {
                            quoted_ranges.push((word.len(), word.len() + next.len_utf8()));
                        }
                        // A marker is never a glob escape char, so the range
                        // above is unaffected by the sentinel this may add.
                        push_literal_char(&mut word, next);
                        self.advance();
                    }
                } else {
                    word.push('\\');
                }
            } else if ch == '('
                && (word.ends_with(['@', '?', '*', '+'])
                    || (self.extglob_bang && word.ends_with('!')))
            {
                // Extglob: @(...), ?(...), *(...), +(...), !(...)
                // Consume through matching ) including nested parens
                let group_start = word.len();
                word.push(ch);
                self.advance();
                let mut depth = 1;
                while let Some(c) = self.peek_char() {
                    // A marker is never `(`, `)`, a quote or a backslash, so
                    // the sentinel this may add leaves the depth counting,
                    // `extglob_escaped` and the `word.pop()` arms below alone.
                    push_literal_char(&mut word, c);
                    self.advance();
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        '\\' => {
                            if let Some(esc) = self.peek_char() {
                                if matches!(esc, '$' | '`') {
                                    // Keep `\$` literal through parse_word.
                                    word.pop();
                                    Self::push_extglob_literal(&mut word, esc);
                                } else {
                                    push_literal_char(&mut word, esc);
                                }
                                self.advance();
                            }
                        }
                        // Quotes inside a group make their text literal:
                        // `@(a|'b)')` has the alternative `b)`.
                        '\'' | '"' => {
                            word.pop();
                            let quote = c;
                            while let Some(q) = self.peek_char() {
                                self.advance();
                                if q == quote {
                                    break;
                                }
                                if quote == '"'
                                    && q == '\\'
                                    && let Some(esc) = self.peek_char()
                                    && matches!(esc, '"' | '\\' | '$' | '`')
                                {
                                    self.advance();
                                    Self::push_extglob_literal(&mut word, esc);
                                    continue;
                                }
                                if quote == '"' && matches!(q, '$' | '`') {
                                    // Expansions still run inside "...".
                                    word.push(q);
                                    continue;
                                }
                                Self::push_extglob_literal(&mut word, q);
                            }
                        }
                        _ => {}
                    }
                }
                extglob_escaped |= word[group_start..].contains('\\');
            } else if ch == '}' {
                // An unmatched `}` inside a word is a literal. `}` is a
                // reserved word, not a metacharacter, so it only terminates a
                // word when it stands alone — bash prints `a}b`, not `a } b`.
                // Brace expansion happens later, on the parsed word.
                word.push(ch);
                self.advance();
            } else if self.is_word_char(ch) {
                // Track glob metacharacters in unquoted portions
                if matches!(ch, '*' | '?' | '[') {
                    has_unquoted_glob = true;
                }
                push_literal_char(&mut word, ch);
                self.advance();
            } else if matches!(ch, ' ' | '\t' | '&' | '|' | '<' | '>' | '(' | ')')
                && self.spaced_subscript
                && (if spaced_ok {
                    Self::open_subscript_depth(&word) > 0
                } else {
                    spaced_ok = self.spaced_subscript_continues(&word);
                    spaced_ok
                })
            {
                word.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        // `a[` / `a[5 +` in assignment position: bash reads on for the
        // `]` that closes the subscript and hits end of input.
        if self.spaced_subscript
            && Self::open_subscript_depth(&word) > 0
            && !self.lookahead().any(|c| c == ']')
        {
            return Some(Token::Error("unterminated subscript".to_string()));
        }

        // Quoted or escaped glob characters are literal (`a"*"`, `a\*`,
        // `a'?'`). With an unquoted glob in the same word they are escaped
        // in place, the QuotedGlobWord convention also used for words that
        // start with a quote. Without one the word never globs, so it is
        // simply quoted. A word with an unquoted expansion keeps the old
        // classification: quoting it would suppress field splitting.
        let quoted_glob = quoted_ranges.iter().any(|&(start, end)| {
            // `(`, `)` and `|` count too: `*\(\)` must not become the
            // extglob `*()`. So does `\`: `[\\]` stays one bracket.
            word[start..end].contains(['*', '?', '[', ']', '{', '}', ',', '(', ')', '|', '\\'])
        });
        // A quoted `-` only matters next to an unquoted glob, where it must
        // stay a literal inside a bracket: `*.[C\-D]` matches `foo.-`.
        let quoted_dash =
            has_unquoted_glob && quoted_ranges.iter().any(|&(s, e)| word[s..e].contains('-'));
        if (quoted_glob || quoted_dash) && has_unquoted_glob {
            return Some(Token::QuotedGlobWord(
                Self::escape_glob_metas_in_quoted_ranges(&word, &quoted_ranges),
            ));
        }
        if extglob_escaped && !has_unquoted_expansion && !has_quoted_expansion {
            // `@(a|'*')` with no match prints `@(a|*)` (quote removal).
            return Some(Token::QuotedGlobWord(
                Self::escape_glob_metas_in_quoted_ranges(&word, &quoted_ranges),
            ));
        }
        if quoted_glob && !has_unquoted_expansion {
            return Some(Token::QuotedWord(word));
        }

        if word.is_empty() {
            None
        } else if has_quoted_expansion && has_unquoted_glob {
            // Mixed quoted/unquoted word with glob chars in the unquoted
            // portion — e.g. `"$var"*.ext`.  Suppress IFS splitting (quoted)
            // but glob expansion must still apply on the unquoted portions.
            Some(Token::QuotedGlobWord(word))
        } else if has_quoted_expansion {
            // A double-quoted segment contained a variable/command expansion.
            // Promote to QuotedWord so the interpreter suppresses IFS field
            // splitting, matching POSIX behaviour for  +"$fmt"  etc.
            Some(Token::QuotedWord(word))
        } else {
            Some(Token::Word(word))
        }
    }

    fn read_single_quoted_string(&mut self) -> Option<Token> {
        self.advance(); // consume opening '
        let mut content = String::new();
        let mut closed = false;

        while let Some(ch) = self.peek_char() {
            if ch == '\'' {
                self.advance(); // consume closing '
                closed = true;
                break;
            }
            content.push(ch);
            self.advance();
        }

        if !closed {
            return Some(Token::Error("unterminated single quote".to_string()));
        }

        // If next char is another quote or word char, concatenate (e.g., 'EOF'"2" -> EOF2).
        // An unquoted expansion or glob in the continuation keeps working
        // (`'a'$x`, `'a'*`); otherwise the whole token is literal. The quoted
        // prefix carries NUL sentinels so `parse_word` never expands its `$`.
        let mut content = {
            let mut escaped = String::with_capacity(content.len());
            Self::push_literal_with_escaped_dollar(&mut escaped, &content);
            escaped
        };
        let quoted_prefix_len = content.len();
        let flags = self.read_continuation_into(&mut content);
        if let Some(error) = flags.error {
            return Some(Token::Error(error));
        }
        // `'a'"$1"`: the double-quoted continuation still expands; the
        // markers keep every segment quoted and end `$1` at its quote.
        // With an unquoted glob the QuotedGlobWord path below keeps quoted
        // results literal.
        if flags.has_unquoted_expansion || (flags.has_quoted_expansion && !flags.has_unquoted_glob)
        {
            // `''"$@"` keeps its empty quoted part as a field of its own.
            let has_empty_quoted =
                quoted_prefix_len == 0 || flags.quoted_ranges.iter().any(|(s, e)| s == e);
            let mut ranges = flags.quoted_ranges;
            ranges.push((0, quoted_prefix_len));
            if flags.has_unquoted_expansion
                && ranges.iter().any(|&(start, end)| {
                    let quoted = &content[start..end];
                    quoted.contains(['*', '?', '[', ']', '{', '}', ',', '(', ')', '|', '\\'])
                        || Self::has_unescaped_dollar(quoted)
                })
            {
                // Preserve quoted glob text as well as IFS boundaries; an
                // empty unquoted substitution must not activate quoted `*`.
                ranges.shared_sort_by_key(|&(start, _)| start);
                return Some(Token::QuotedGlobWord(
                    Self::escape_glob_metas_in_quoted_ranges(&content, &ranges),
                ));
            }
            Self::apply_quote_markers(&mut content, ranges);
            if !flags.has_unquoted_expansion && !flags.has_unquoted_glob && !has_empty_quoted {
                // Nothing in it splits or globs: a quoted word whose
                // markers only end names at quote boundaries.
                return Some(Token::QuotedWord(content));
            }
            return Some(Token::Word(content));
        }
        if flags.has_unquoted_glob {
            let mut ranges = flags.quoted_ranges;
            ranges.push((0, quoted_prefix_len));
            ranges.shared_sort_by_key(|&(s, _)| s);
            return Some(Token::QuotedGlobWord(
                Self::escape_glob_metas_in_quoted_ranges(&content, &ranges),
            ));
        }

        // Single-quoted strings are literal - no variable expansion. Quote-boundary
        // markers are only for parsed mixed words; LiteralWord keeps contents raw.
        // Also decode any NUL escape sentinels from continued double-quoted segments.
        Some(Token::LiteralWord(Self::strip_markers_decode_sentinels(
            &content,
        )))
    }

    /// After a closing quote, read any adjacent quoted or unquoted word chars
    /// into `content`.  Handles concatenation like `'foo'"bar"baz` -> `foobarbaz`.
    fn read_continuation_into(&mut self, content: &mut String) -> ContinuationFlags {
        let mut flags = ContinuationFlags::default();
        loop {
            match self.peek_char() {
                Some('\'') => {
                    self.advance(); // opening '
                    let start = content.len();
                    let mut closed = false;
                    while let Some(ch) = self.peek_char() {
                        if ch == '\'' {
                            self.advance(); // closing '
                            closed = true;
                            break;
                        }
                        if matches!(ch, '\x00' | '$') {
                            content.push('\x00');
                        }
                        push_literal_char(content, ch);
                        self.advance();
                    }
                    if !closed {
                        flags.error = Some("unterminated single quote".to_string());
                        break;
                    }
                    flags.quoted_ranges.push((start, content.len()));
                }
                Some('"') => {
                    self.advance(); // opening "
                    let start = content.len();
                    match self.read_dquote_body(content) {
                        Ok(true) => {}
                        Ok(false) => {
                            flags.error = Some("unterminated double quote".to_string());
                            break;
                        }
                        Err(msg) => {
                            flags.error = Some(msg);
                            break;
                        }
                    }
                    // `'a'"$x"`: the double-quoted segment still expands.
                    if Self::has_unescaped_dollar(&content[start..]) {
                        flags.has_quoted_expansion = true;
                    }
                    flags.quoted_ranges.push((start, content.len()));
                }
                Some('$') => {
                    // Check for $'...' ANSI-C quoting in continuation
                    let mut lookahead = self.lookahead();
                    lookahead.next(); // skip $
                    if lookahead.next() == Some('\'') {
                        self.advance(); // consume $
                        self.advance(); // consume opening '
                        let start = content.len();
                        let (segment, closed) = self.read_dollar_single_quoted_content();
                        if !closed {
                            flags.error = Some("unterminated single quote".to_string());
                            break;
                        }
                        Self::push_literal_with_escaped_dollar(content, &segment);
                        flags.quoted_ranges.push((start, content.len()));
                    } else {
                        flags.has_unquoted_expansion = true;
                        content.push('$');
                        self.advance();
                        // `"a"$(cmd)`, `"a"$((n))`, `"a"${x:-a b}`: read the
                        // whole expansion, as `read_word` does.
                        if let Err(e) = self.read_continuation_expansion(content) {
                            flags.error = Some(e);
                            break;
                        }
                    }
                }
                Some('`') => {
                    // `"a"`cmd``: the backquoted form of `"a"$(cmd)`.
                    flags.has_unquoted_expansion = true;
                    if let Err(e) = self.read_backtick_into(content) {
                        flags.error = Some(e);
                        break;
                    }
                }
                Some('\\') => {
                    // Backslash escape after a quoted segment: `'a'\''b'`.
                    self.advance();
                    match self.peek_char() {
                        // Line continuation.
                        Some('\n') => {
                            self.advance();
                        }
                        Some(next) => {
                            let start = content.len();
                            if next == '$' {
                                content.push('\x00');
                            }
                            push_literal_char(content, next);
                            self.advance();
                            flags.quoted_ranges.push((start, content.len()));
                        }
                        None => content.push('\\'),
                    }
                }
                Some('(')
                    if content.ends_with(['@', '?', '*', '+'])
                        || (self.extglob_bang && content.ends_with('!')) =>
                {
                    // `"$*"*@(.py|cc)`: an extglob group after a quoted start.
                    // Same marker handling as the `read_word_from` twin: a
                    // marker is never `(`, `)` or a backslash, so the sentinel
                    // leaves the depth counting alone.
                    let mut depth = 0usize;
                    while let Some(c) = self.peek_char() {
                        push_literal_char(content, c);
                        self.advance();
                        match c {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            '\\' => {
                                if let Some(e) = self.peek_char() {
                                    push_literal_char(content, e);
                                    self.advance();
                                }
                            }
                            _ => {}
                        }
                    }
                    flags.has_unquoted_glob = true;
                }
                Some(ch) if self.is_word_char(ch) || matches!(ch, '{' | '}') => {
                    // `{` marks possible brace expansion, like a glob char.
                    if matches!(ch, '*' | '?' | '[' | '{') {
                        flags.has_unquoted_glob = true;
                    }
                    push_literal_char(content, ch);
                    self.advance();
                }
                _ => break,
            }
        }
        flags
    }

    /// After an unquoted `$` in a quoted word's continuation, read a
    /// `$(...)`, `$((...))` or `${...}` body into `content`. Other forms
    /// (`$name`, `$?`) are word chars the caller reads itself.
    fn read_continuation_expansion(&mut self, content: &mut String) -> Result<(), String> {
        match self.peek_char() {
            Some('(') => {
                content.push('(');
                self.advance();
                if self.peek_char() == Some('(') {
                    content.push('(');
                    self.advance();
                    let mut depth = 2;
                    while let Some(c) = self.peek_char() {
                        content.push(c);
                        self.advance();
                        if c == '(' {
                            depth += 1;
                        } else if c == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    if depth != 0 {
                        self.unclosed(UNCLOSED_ARITHMETIC);
                    }
                } else if !self.read_command_subst_body(content) {
                    return Err("unterminated command substitution".to_string());
                }
            }
            Some('{') => {
                content.push('{');
                self.advance();
                self.read_unquoted_param_body(content)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Add quote markers in one rebuild pass. Adjacent quoted ranges are
    /// equivalent to one quoted span. An empty range (`""$x`) keeps its
    /// marker pair: an empty quoted part still makes a field.
    fn apply_quote_markers(content: &mut String, mut ranges: Vec<(usize, usize)>) {
        if ranges.is_empty() {
            return;
        }
        ranges.shared_sort();

        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            // Touching non-empty segments stay apart: `"$x"'c'` must end
            // `$x` at the boundary between them. An empty one never merges
            // (`"$@"""` and `''"$@"` keep their empty quoted part); repeated
            // empty ranges at one spot (`""""`) collapse to one marker pair.
            if start == end && merged.last() == Some(&(start, end)) {
                continue;
            }
            if let Some((_, last_end)) = merged.last_mut()
                && start < *last_end
            {
                *last_end = (*last_end).max(end);
                continue;
            }
            merged.push((start, end));
        }

        let mut marked = String::with_capacity(content.len() + merged.len() * 2);
        let mut cursor = 0;
        for (start, end) in merged {
            marked.push_str(&content[cursor..start]);
            marked.push(QUOTED_SEGMENT_START);
            marked.push_str(&content[start..end]);
            marked.push(QUOTED_SEGMENT_END);
            cursor = end;
        }
        marked.push_str(&content[cursor..]);
        *content = marked;
    }

    /// Read ANSI-C quoted content ($'...').
    /// Opening $' already consumed. Returns the resolved string.
    /// Read the body of an unquoted `${...}` after the opening `${`, through
    /// the closing `}`.
    ///
    /// Important decision: quoting inside an unquoted expansion is resolved
    /// here, where the context is known. `'...'` and `$'...'` become a
    /// double-quoted span whose every char is NUL-escaped, so it stays literal
    /// and quoted through operand expansion (no `$`, no glob) and a `}` or `/`
    /// inside it never ends the operand. Inside `"..."` spans and after `\`,
    /// braces are NUL-escaped for the same reason. Bash keeps `'` literal in a
    /// double-quoted `${x:-'d'}`, which `read_param_expansion_into` handles.
    ///
    /// Field splitting of an unquoted `${x:-'a  b'}` keeps those quoted
    /// spans whole (`Interpreter::split_word_segments`).
    fn read_unquoted_param_body(&mut self, word: &mut String) -> Result<(), String> {
        self.read_unquoted_operand(word, 1)
    }

    /// [`Self::read_unquoted_param_body`] at `open` levels of `${`, also for
    /// the rest of a body after its operator.
    fn read_unquoted_operand(&mut self, word: &mut String, open: usize) -> Result<(), String> {
        fn push_escaped(word: &mut String, content: &str) {
            for ch in content.chars() {
                word.push('\x00');
                word.push(ch);
            }
        }
        let mut depth = open;
        // Inside an array subscript (`${a['k']}`) quotes stay raw: subscript
        // evaluation removes them itself.
        let mut subscript = 0usize;
        while let Some(c) = self.peek_char() {
            self.advance();
            match c {
                '[' => {
                    subscript += 1;
                    word.push(c);
                }
                ']' => {
                    subscript = subscript.saturating_sub(1);
                    word.push(c);
                }
                '\'' if subscript > 0 => {
                    word.push(c);
                    while let Some(q) = self.peek_char() {
                        self.advance();
                        word.push(q);
                        if q == '\'' {
                            break;
                        }
                    }
                }
                '\\' => match self.peek_char() {
                    // The character itself. A `\$` left as it is would start
                    // an expansion when the operand is parsed.
                    Some(n)
                        if matches!(n, '{' | '}')
                            || (subscript == 0 && matches!(n, '$' | '`' | '"')) =>
                    {
                        self.advance();
                        word.push('\x00');
                        word.push(n);
                    }
                    Some(n) => {
                        self.advance();
                        word.push('\\');
                        if subscript > 0 {
                            word.push(n);
                        } else {
                            push_literal_char(word, n);
                        }
                    }
                    None => word.push('\\'),
                },
                '\'' => {
                    let mut content = String::new();
                    let mut closed = false;
                    while let Some(q) = self.peek_char() {
                        self.advance();
                        if q == '\'' {
                            closed = true;
                            break;
                        }
                        content.push(q);
                    }
                    if !closed {
                        return Err("unterminated single quote".to_string());
                    }
                    word.push('"');
                    push_escaped(word, &content);
                    word.push('"');
                }
                '"' => {
                    word.push('"');
                    let mut closed = false;
                    while let Some(q) = self.peek_char() {
                        self.advance();
                        match q {
                            '"' => {
                                closed = true;
                                break;
                            }
                            '\\' => {
                                match self.advance() {
                                    // The character itself, quoted.
                                    Some(n @ ('$' | '`' | '"' | '\\')) => {
                                        word.push('\x00');
                                        word.push(n);
                                    }
                                    Some('\n') => {}
                                    Some(n) => {
                                        word.push('\\');
                                        push_literal_char(word, n);
                                    }
                                    None => word.push('\\'),
                                }
                                continue;
                            }

                            '$' if self.peek_char() == Some('{') => {
                                self.advance();
                                word.push_str("${");
                                self.read_nested_param_expansion(word, depth + 1)?;
                                continue;
                            }
                            // The substitution owns its quotes and braces.
                            '$' if self.peek_char() == Some('(') => {
                                self.advance();
                                word.push_str("$(");
                                if !self.read_command_subst_body(word) {
                                    return Err("unterminated command substitution".to_string());
                                }
                                continue;
                            }
                            '`' => {
                                self.unread_char('`');
                                self.read_dquote_backtick_into(word, false);
                                continue;
                            }
                            // Bare braces are literal.
                            '{' | '}' => word.push('\x00'),
                            _ => {}
                        }
                        push_literal_char(word, q);
                    }
                    if !closed {
                        return Err("unterminated double quote".to_string());
                    }
                    word.push('"');
                }
                '$' if self.peek_char() == Some('\'') => {
                    self.advance();
                    let (content, closed) = self.read_dollar_single_quoted_content();
                    if !closed {
                        return Err("unterminated single quote".to_string());
                    }
                    word.push('"');
                    push_escaped(word, &content);
                    word.push('"');
                }
                '$' if self.peek_char() == Some('{') => {
                    self.advance();
                    word.push_str("${");
                    if depth >= self.max_subst_depth {
                        return Err("parameter expansion nesting too deep".to_string());
                    }
                    depth += 1;
                }
                // `${x:-$(echo })}`: braces inside a command substitution
                // belong to it.
                '$' if self.peek_char() == Some('(') => {
                    self.advance();
                    word.push_str("$(");
                    if !self.read_command_subst_body(word) {
                        return Err("unterminated command substitution".to_string());
                    }
                }
                '`' => {
                    self.unread_char('`');
                    self.read_backtick_into(word)?;
                }
                '}' => {
                    word.push('}');
                    depth -= 1;
                    if depth < open {
                        break;
                    }
                }
                // Subscript text stays verbatim for subscript evaluation; see
                // `read_param_expansion_into`.
                _ if subscript > 0 => word.push(c),
                // Only `${` nests: `${v#*{}` ends at its first `}`.
                '{' => word.push_str("\x00{"),
                _ => push_literal_char(word, c),
            }
        }
        if depth >= open {
            self.unclosed(UNCLOSED_PARAMETER);
        }
        Ok(())
    }

    fn read_dollar_single_quoted_content(&mut self) -> (String, bool) {
        let mut out = String::new();
        // `\xHH` / `\NNN` give bytes: a run that is valid UTF-8 is that
        // text (`$'\xc3\xa9'` is `é`, as bash prints it); other bytes keep
        // their one-char-per-byte decoding (L-STREAM-001).
        let mut bytes: Vec<u8> = Vec::new();
        let mut closed = false;
        while let Some(ch) = self.peek_char() {
            let continues_bytes = ch == '\\' && self.next_is_byte_escape();
            if !bytes.is_empty() && !continues_bytes {
                Self::flush_escape_bytes(&mut out, &mut bytes);
            }
            if ch == '\'' {
                self.advance();
                closed = true;
                break;
            }
            if ch == '\\' {
                self.advance();
                if let Some(esc) = self.peek_char() {
                    self.advance();
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'a' => out.push('\x07'),
                        'b' => out.push('\x08'),
                        'f' => out.push('\x0C'),
                        'v' => out.push('\x0B'),
                        'e' | 'E' => out.push('\x1B'),
                        '\\' => out.push('\\'),
                        '\'' => out.push('\''),
                        '"' => out.push('"'),
                        '?' => out.push('?'),
                        // `\cX`: the control character, X's low five bits;
                        // `\c?` is DEL (0x7f), as in bash.
                        'c' if self.peek_char().is_some_and(|c| c.is_ascii() && c != '\'') => {
                            let ctl = self.peek_char().map_or(0, |c| c as u8);
                            self.advance();
                            // `\c\\` takes both backslashes.
                            if ctl == b'\\' && self.peek_char() == Some('\\') {
                                self.advance();
                            }
                            bytes.push(if ctl == b'?' { 0x7f } else { ctl & 0x1f });
                        }
                        'x' => {
                            let mut hex = String::new();
                            for _ in 0..2 {
                                if let Some(h) = self.peek_char() {
                                    if h.is_ascii_hexdigit() {
                                        hex.push(h);
                                        self.advance();
                                    } else {
                                        break;
                                    }
                                }
                            }
                            if hex.is_empty() {
                                // bash keeps a `\x` with no hex digits as is.
                                out.push_str("\\x");
                            } else if let Ok(val) = u8::from_str_radix(&hex, 16) {
                                bytes.push(val);
                            }
                        }
                        'u' => {
                            let mut hex = String::new();
                            for _ in 0..4 {
                                if let Some(h) = self.peek_char() {
                                    if h.is_ascii_hexdigit() {
                                        hex.push(h);
                                        self.advance();
                                    } else {
                                        break;
                                    }
                                }
                            }
                            if hex.is_empty() {
                                // bash keeps `\u` with no hex digits as is.
                                out.push_str("\\u");
                            } else if let Ok(val) = u32::from_str_radix(&hex, 16)
                                && let Some(c) = char::from_u32(val)
                            {
                                out.push(c);
                            }
                        }
                        'U' => {
                            let mut hex = String::new();
                            for _ in 0..8 {
                                if let Some(h) = self.peek_char() {
                                    if h.is_ascii_hexdigit() {
                                        hex.push(h);
                                        self.advance();
                                    } else {
                                        break;
                                    }
                                }
                            }
                            if hex.is_empty() {
                                // bash keeps `\U` with no hex digits as is.
                                out.push_str("\\U");
                            } else if let Ok(val) = u32::from_str_radix(&hex, 16)
                                && let Some(c) = char::from_u32(val)
                            {
                                out.push(c);
                            }
                        }
                        '0'..='7' => {
                            let mut oct = String::new();
                            oct.push(esc);
                            for _ in 0..2 {
                                if let Some(o) = self.peek_char() {
                                    if o.is_ascii_digit() && o < '8' {
                                        oct.push(o);
                                        self.advance();
                                    } else {
                                        break;
                                    }
                                }
                            }
                            if let Ok(val) = u8::from_str_radix(&oct, 8) {
                                bytes.push(val);
                            }
                        }
                        _ => {
                            out.push('\\');
                            out.push(esc);
                        }
                    }
                } else {
                    out.push('\\');
                }
                continue;
            }
            out.push(ch);
            self.advance();
        }
        Self::flush_escape_bytes(&mut out, &mut bytes);
        // bash strings are C strings: a decoded NUL ends the text
        // (`$'x\0y'` is `x`).
        if let Some(nul) = out.find('\0') {
            out.truncate(nul);
        }
        (out, closed)
    }

    /// After a `\` at the current position: is it `\xH` or `\N` (octal)?
    fn next_is_byte_escape(&self) -> bool {
        let mut it = self.reinject_buf.iter().copied().chain(self.chars.clone());
        it.next();
        match it.next() {
            Some('x') => it.next().is_some_and(|h| h.is_ascii_hexdigit()),
            Some(c) => ('0'..='7').contains(&c),
            None => false,
        }
    }

    fn flush_escape_bytes(out: &mut String, bytes: &mut Vec<u8>) {
        match std::str::from_utf8(bytes) {
            Ok(text) => out.push_str(text),
            Err(_) => out.extend(bytes.iter().map(|&b| b as char)),
        }
        bytes.clear();
    }

    /// Append a literal segment while protecting sentinel-sensitive bytes from parse_word expansion.
    fn push_literal_with_escaped_dollar(dst: &mut String, segment: &str) {
        for ch in segment.chars() {
            // `\x1e`/`\x1f` are this lexer's quote-boundary markers; a decoded
            // `$'\x1f'` byte must stay data (`SEP=$'\x1f'` is a common idiom).
            if matches!(ch, '\x00' | '$' | '\u{1e}' | '\u{1f}') {
                dst.push('\x00');
            }
            dst.push(ch);
        }
    }

    /// Characters `escape_glob_metas_in_quoted_ranges` backslash-escapes.
    /// Decode the body of `$'...'` at the start of `s` (just after `$'`):
    /// the resolved text and the bytes consumed through the closing `'`.
    pub(crate) fn decode_ansi_c_body(s: &str) -> Option<(String, usize)> {
        let mut lexer = Lexer::new(s);
        let (text, closed) = lexer.read_dollar_single_quoted_content();
        closed.then_some((text, lexer.position.offset))
    }

    /// Push a `$` just consumed inside double quotes. Before `'`
    /// (`"$'q'"`) or the closing `"` it starts no expansion, so it gets the
    /// NUL sentinel and stays a literal `$` even when quoted text follows
    /// (`"$"'q'`). `$$` is consumed whole (returns true) so its second `$`
    /// is not mistaken for a lone one before `"`.
    /// After `$` (already in `word`) at `[`: read `[expr]` up to the
    /// matching `]` and append it as `((expr))`, so `$[i + 1]` is the
    /// arithmetic expansion `$((i + 1))` (bash's deprecated synonym).
    fn read_dollar_bracket_arith(&mut self, word: &mut String) {
        self.advance(); // '['
        word.push_str("((");
        let mut depth = 1usize;
        while let Some(c) = self.peek_char() {
            self.advance();
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            word.push(c);
        }
        if depth != 0 {
            self.unclosed("unterminated subscript");
        }
        word.push_str("))");
    }

    fn take_dquote_dollar(&mut self, word: &mut String) -> bool {
        let next = self.peek_char();
        if matches!(next, Some('\'' | '"') | None) {
            word.push('\x00');
        }
        word.push('$');
        if next == Some('$') {
            word.push('$');
            self.advance();
            return true;
        }
        false
    }

    /// Push one quoted character of an extglob group so it stays literal:
    /// pattern metacharacters get a backslash, `$`/`` ` `` the NUL sentinel.
    ///
    /// The final push goes through [`push_literal_char`] so a quote-boundary
    /// marker byte gets the sentinel too, without a backslash it does not need
    /// (it is no glob metacharacter). Without that, `@('A<1f>B')` lost the byte
    /// while the unquoted `@(A<1f>B)` kept it.
    fn push_extglob_literal(word: &mut String, ch: char) {
        if Self::is_glob_escape_char(ch) || matches!(ch, '"' | '\'') {
            word.push('\\');
        } else if matches!(ch, '$' | '`') {
            word.push('\\');
            word.push('\x00');
        }
        push_literal_char(word, ch);
    }

    pub(super) fn is_glob_escape_char(ch: char) -> bool {
        matches!(
            ch,
            '\\' | '*'
                | '?'
                | '['
                | ']'
                | '{'
                | '}'
                | ','
                | '@'
                | '!'
                | '+'
                | '('
                | ')'
                | '|'
                | '-'
        )
    }

    /// Whether `content` holds a `$` not escaped by the NUL sentinel.
    fn has_unescaped_dollar(content: &str) -> bool {
        let mut prev = None;
        for ch in content.chars() {
            if ch == '$' && prev != Some('\x00') {
                return true;
            }
            prev = Some(ch);
        }
        false
    }

    /// Drop quote-boundary markers and decode NUL escape sentinels in one
    /// pass, so a NUL-escaped marker byte survives as data.
    fn strip_markers_decode_sentinels(segment: &str) -> String {
        let mut out = String::with_capacity(segment.len());
        let mut chars = segment.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\x00' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '\u{1e}' | '\u{1f}' => {}
                c => out.push(c),
            }
        }
        out
    }

    /// Read a backquoted command inside double quotes (opening `` ` `` not
    /// yet consumed) into `content` as `$(...)`. `\"` is `"` there, but keeps
    /// its backslash when the command is in a `${...}`.
    fn read_dquote_backtick_into(&mut self, content: &mut String, in_operand: bool) {
        self.advance(); // consume opening `
        content.push_str("$(");
        if self.peek_char() == Some('(') {
            content.push(' ');
        }
        let body_start = content.len();
        let mut closed = false;
        while let Some(c) = self.peek_char() {
            if c == '`' {
                self.advance();
                closed = true;
                break;
            }
            if c == '\\' {
                self.advance();
                if let Some(next) = self.peek_char() {
                    if matches!(next, '$' | '`' | '\\') || (next == '"' && !in_operand) {
                        content.push(next);
                        self.advance();
                    } else {
                        content.push('\\');
                        content.push(next);
                        self.advance();
                    }
                }
            } else {
                content.push(c);
                self.advance();
            }
        }
        if !closed {
            self.unclosed(UNCLOSED_BACKTICK);
        }
        defer_backtick_syntax_error(
            content,
            body_start,
            self.max_subst_depth,
            self.in_backtick_check,
        );
        content.push(')');
    }

    /// Read a double-quoted body after the opening `"` (consumed) up to
    /// and including the closing `"`, appending it to `content` in the
    /// form `parse_word` expands. Returns whether the quote closed.
    fn read_dquote_body(&mut self, content: &mut String) -> std::result::Result<bool, String> {
        let mut closed = false;
        while let Some(ch) = self.peek_char() {
            match ch {
                '"' => {
                    self.advance(); // consume closing "
                    closed = true;
                    break;
                }
                '\\' => {
                    self.advance();
                    if let Some(next) = self.peek_char() {
                        // Handle escape sequences
                        match next {
                            '\n' => {
                                // \<newline> is line continuation: discard both
                                self.advance();
                            }
                            '$' => {
                                // Use NUL sentinel so parse_word() treats this
                                // as a literal '$' rather than a variable expansion.
                                content.push('\x00');
                                content.push('$');
                                self.advance();
                            }
                            '"' | '\\' | '`' => {
                                content.push(next);
                                self.advance();
                            }
                            _ => {
                                content.push('\\');
                                push_literal_char(content, next);
                                self.advance();
                            }
                        }
                    }
                }
                '$' => {
                    self.advance();
                    if self.take_dquote_dollar(content) {
                        continue;
                    }
                    if self.peek_char() == Some('[') {
                        self.read_dollar_bracket_arith(content);
                    } else if self.peek_char() == Some('(') {
                        // $(...) command substitution — track paren depth
                        content.push('(');
                        self.advance();
                        self.read_command_subst_into(content);
                    } else if self.peek_char() == Some('{') {
                        // ${...} parameter expansion — track brace depth so
                        // inner quotes (e.g. ${arr["key"]}) don't end the string
                        content.push('{');
                        self.advance();
                        self.read_param_expansion_into(content)?;
                    }
                }
                '`' => self.read_dquote_backtick_into(content, false),
                _ => {
                    push_literal_char(content, ch);
                    self.advance();
                }
            }
        }

        Ok(closed)
    }

    fn read_double_quoted_string(&mut self) -> Option<Token> {
        self.advance(); // consume opening "
        let mut content = String::new();
        let closed = match self.read_dquote_body(&mut content) {
            Ok(closed) => closed,
            Err(msg) => return Some(Token::Error(msg)),
        };

        if !closed {
            return Some(Token::Error("unterminated double quote".to_string()));
        }

        // Check for continuation after closing quote: "foo"bar or "foo"/* etc.
        // If there's adjacent unquoted content (word chars, globs, more quotes),
        // concatenate so the word stays a single token.  When the continuation
        // contains glob metacharacters, return QuotedGlobWord so the interpreter
        // suppresses IFS splitting (the double-quoted segment) while still
        // performing glob expansion on the unquoted portion.
        if let Some(ch) = self.peek_char()
            && (self.is_word_char(ch) || matches!(ch, '\'' | '"' | '$' | '{' | '}'))
        {
            let quoted_prefix_len = content.len();
            let flags = self.read_continuation_into(&mut content);
            if let Some(error) = flags.error {
                return Some(Token::Error(error));
            }
            // `"$@"""`: an empty quoted segment next to an expansion makes
            // a field even when `"$@"` expands to nothing, so the segments
            // must stay separate parts (markers) instead of one QuotedWord.
            let empty_quoted_beside_expansion = Self::has_unescaped_dollar(&content)
                && (quoted_prefix_len == 0 || flags.quoted_ranges.iter().any(|(s, e)| s == e));
            // `"$x"c`, `"a"'b'"$x"`: an expansion in a quoted segment needs
            // the markers too, or `$x` would read on into `$xc`. With an
            // unquoted glob and no unquoted expansion the QuotedGlobWord
            // path below keeps quoted results literal.
            if flags.has_unquoted_expansion
                || empty_quoted_beside_expansion
                || (!flags.has_unquoted_glob
                    && (flags.has_quoted_expansion
                        || Self::has_unescaped_dollar(&content[..quoted_prefix_len])))
            {
                let mut ranges = flags.quoted_ranges;
                ranges.push((0, quoted_prefix_len));
                if flags.has_unquoted_expansion
                    && ranges.iter().any(|&(start, end)| {
                        let quoted = &content[start..end];
                        quoted.contains(['*', '?', '[', ']', '{', '}', ',', '(', ')', '|', '\\'])
                            || Self::has_unescaped_dollar(quoted)
                    })
                {
                    ranges.shared_sort_by_key(|&(start, _)| start);
                    return Some(Token::QuotedGlobWord(
                        Self::escape_glob_metas_in_quoted_ranges(&content, &ranges),
                    ));
                }
                // Build marker-delimited quoted spans in one pass so hostile
                // many-continuation words cannot trigger quadratic insertion work.
                Self::apply_quote_markers(&mut content, ranges);
                if !flags.has_unquoted_expansion
                    && !flags.has_unquoted_glob
                    && !empty_quoted_beside_expansion
                {
                    return Some(Token::QuotedWord(content));
                }
                return Some(Token::Word(content));
            }
            if flags.has_unquoted_glob {
                // Escape glob metacharacters inside quoted ranges (initial double-quoted
                // prefix + any further quoted segments from read_continuation_into) so
                // the glob expander treats them as literals, not active patterns.
                let mut ranges = flags.quoted_ranges;
                if quoted_prefix_len > 0 {
                    ranges.push((0, quoted_prefix_len));
                }
                ranges.shared_sort_by_key(|&(s, _)| s);
                return Some(Token::QuotedGlobWord(
                    Self::escape_glob_metas_in_quoted_ranges(&content, &ranges),
                ));
            }
            return Some(Token::QuotedWord(content));
        }

        Some(Token::QuotedWord(content))
    }

    /// Escape glob metacharacters within quoted byte ranges so that the glob
    /// expander treats them as literal characters rather than active patterns.
    /// Each range is also wrapped in quote-segment markers: `parse_word` then
    /// ends a variable name at the closing quote (`"$x"zz*` reads `$x`, not
    /// `$xzz`) and records which parts were quoted for field splitting.
    /// Ranges must be sorted and non-overlapping.
    fn escape_glob_metas_in_quoted_ranges(s: &str, quoted_ranges: &[(usize, usize)]) -> String {
        if quoted_ranges.is_empty() {
            return s.to_string();
        }
        // Reuse the one-pass marker builder: adjacent spans still end variable
        // names, and empty quoted spans retain a field without quadratic work.
        let mut marked = s.to_string();
        Self::apply_quote_markers(&mut marked, quoted_ranges.to_vec());
        let char_vec: Vec<char> = marked.chars().collect();
        let mut result = String::with_capacity(marked.len() + 8);
        // Stack of opening delimiters ('{'  or  '(') for active ${ } / $( ) constructs.
        // While non-empty we are inside an expansion and must NOT escape anything,
        // because the content is still unexpanded at parse time and characters like
        // { } [ ] are structural (e.g. ${arr[0]}, $(cmd)).
        let mut expansion_stack: Vec<char> = Vec::new();
        let n = char_vec.len();
        let mut i = 0usize;
        let mut marked_quoted = false;

        while i < n {
            let ch = char_vec[i];
            // Sentinel pairs are indivisible; escaped NUL/marker bytes stay data.
            if ch == '\x00'
                && let Some(&next) = char_vec.get(i + 1)
                && matches!(
                    next,
                    '\x00' | '$' | QUOTED_SEGMENT_START | QUOTED_SEGMENT_END
                )
            {
                result.push(ch);
                result.push(next);
                i += 2;
                continue;
            }

            if matches!(ch, QUOTED_SEGMENT_START | QUOTED_SEGMENT_END) {
                marked_quoted = ch == QUOTED_SEGMENT_START;
                result.push(ch);
                i += 1;
                continue;
            }
            let in_quoted = marked_quoted;
            if in_quoted {
                if expansion_stack.is_empty() && ch == '$' {
                    // Peek at next char to detect ${ or $(
                    if let Some(&next) = char_vec.get(i + 1)
                        && (next == '{' || next == '(')
                    {
                        expansion_stack.push(next);
                        result.push(ch);
                        result.push(next);
                        i += 2;
                        continue;
                    }
                    // `"$*"*`, `"$@"x*`, `"$?"`: a special parameter's
                    // name is not a glob character.
                    if let Some(&next) = char_vec.get(i + 1)
                        && matches!(next, '*' | '@' | '?' | '!' | '-')
                    {
                        result.push(ch);
                        result.push(next);
                        i += 2;
                        continue;
                    }
                } else if !expansion_stack.is_empty() {
                    // Track nesting: ${ … { … } … } and $( … ( … ) … )
                    let top = *expansion_stack.last().unwrap();
                    match (top, ch) {
                        ('{', '{') | ('(', '(') => expansion_stack.push(ch),
                        ('{', '}') | ('(', ')') => {
                            expansion_stack.pop();
                        }
                        _ => {}
                    }
                    result.push(ch);
                    i += 1;
                    continue;
                }

                // Outside any ${ }/$( ) construct: escape glob / brace / extglob metas
                // so that runtime brace-expansion and glob-expansion treat them as literals,
                // matching how bash handles metacharacters inside double quotes.
                if expansion_stack.is_empty()
                    && matches!(
                        ch,
                        '\\' | '*'
                            | '?'
                            | '['
                            | ']'
                            | '{'
                            | '}'
                            | ','
                            | '@'
                            | '!'
                            | '+'
                            | '('
                            | ')'
                            | '|'
                            | '-'
                    )
                {
                    result.push('\\');
                }
            }

            result.push(ch);
            i += 1;
        }
        result
    }

    /// Read command substitution content after `$(`, handling nested parens,
    /// quotes, comments and heredoc bodies (see `subst_scan`). Appends chars
    /// to `content` and adds the closing `)`.
    fn read_command_subst_into(&mut self, content: &mut String) {
        self.read_command_subst_body(content);
    }

    /// Like `read_command_subst_into`; returns whether the closing `)` was
    /// found. The scanner is iterative, so deep nesting cannot overflow the
    /// host stack here (TM-DOS-044).
    fn read_command_subst_body(&mut self, content: &mut String) -> bool {
        let mut scanner = super::subst_scan::SubstScanner::new();
        while let Some(c) = self.advance() {
            content.push(c);
            if scanner.feed(c) == super::subst_scan::Step::Close {
                return true;
            }
        }
        false
    }

    /// Consume a `<(...)`/`>(...)` body after its opening token, through the
    /// closing `)`, with the same scanner as `$(...)`. Nothing is copied; the
    /// caller slices the source. Returns whether the `)` was found.
    pub fn skip_subst_body(&mut self) -> bool {
        let mut scanner = super::subst_scan::SubstScanner::new();
        while let Some(c) = self.advance() {
            if scanner.feed(c) == super::subst_scan::Step::Close {
                return true;
            }
        }
        false
    }

    /// Read parameter expansion content after `${`, handling nested braces and quotes.
    /// In bash, quotes inside `${...}` (e.g. `${arr["key"]}`) don't terminate the
    /// outer double-quoted string. Appends chars including closing `}` to `content`.
    /// THREAT[TM-DOS-045]: track nested `${...}` iteratively. This lexer runs
    /// before parser fuel is checked, so recursion here can overflow the host stack.
    fn read_param_expansion_into(&mut self, content: &mut String) -> Result<(), String> {
        self.read_nested_param_expansion(content, 1)
    }

    /// [`Self::read_param_expansion_into`] at `open` levels of `${`. It
    /// recurses only for `"${...}"` inside an operand's own quotes, whose
    /// quotes nest again; `max_subst_depth` caps that (TM-DOS-045).
    fn read_nested_param_expansion(
        &mut self,
        content: &mut String,
        open: usize,
    ) -> Result<(), String> {
        if open > self.max_subst_depth {
            return Err("parameter expansion nesting too deep".to_string());
        }
        let mut depth = open;
        // Subscript text is handed to arithmetic (`${a[i+1]}`) or associative
        // key expansion (`${m[k]}`), which resolve quoting themselves and have
        // their own handling of marker bytes, so it is copied verbatim and
        // `push_literal_char` is applied only to operand text.
        let mut subscript = 0usize;
        // Where the text after each open `${` begins.
        let mut starts = vec![content.len()];
        while let Some(c) = self.peek_char() {
            let start = starts.last().copied().unwrap_or_default();
            match c {
                // bash reads a pattern and a replacement as unquoted text,
                // also inside `"..."`: `"${s//\"/\\\"}"`.
                '#' | '%' | '/' | '^' | ','
                    if subscript == 0 && is_parameter(&content[start..]) =>
                {
                    self.read_unquoted_operand(content, depth)?;
                    starts.pop();
                    depth -= 1;
                    if depth < open {
                        break;
                    }
                }
                '[' => {
                    subscript += 1;
                    content.push(c);
                    self.advance();
                }
                ']' => {
                    subscript = subscript.saturating_sub(1);
                    content.push(c);
                    self.advance();
                }
                // Only `${` nests: `"${v-{}"` ends at its first `}`.
                '{' => {
                    if subscript == 0 {
                        content.push('\x00');
                    }
                    content.push(c);
                    self.advance();
                }
                '}' => {
                    starts.pop();
                    depth -= 1;
                    self.advance();
                    content.push('}');
                    if depth < open {
                        break;
                    }
                }
                '"' => {
                    // Quotes inside ${...} are part of the expansion, not string
                    // delimiters. Braces inside them are literal
                    // (`"${v-"}"}"` is `}`) unless they belong to a nested `${`.
                    content.push('"');
                    self.advance();
                    while let Some(q) = self.peek_char() {
                        self.advance();
                        match q {
                            '"' => {
                                content.push('"');
                                break;
                            }
                            '\\' => match self.advance() {
                                // The character itself, quoted.
                                Some(n @ ('$' | '`' | '"' | '\\')) => {
                                    content.push('\x00');
                                    content.push(n);
                                }
                                Some('\n') => {}
                                Some(n) => {
                                    content.push('\\');
                                    push_literal_char(content, n);
                                }
                                None => content.push('\\'),
                            },
                            '$' if self.peek_char() == Some('{') => {
                                self.advance();
                                content.push_str("${");
                                self.read_nested_param_expansion(content, depth + 1)?;
                            }
                            // The substitution owns its quotes and braces.
                            '$' if self.peek_char() == Some('(') => {
                                self.advance();
                                content.push_str("$(");
                                self.read_command_subst_into(content);
                            }
                            '`' => {
                                self.unread_char('`');
                                self.read_dquote_backtick_into(content, true);
                            }
                            '{' | '}' => {
                                content.push('\x00');
                                content.push(q);
                            }
                            _ => push_literal_char(content, q),
                        }
                    }
                }
                '\'' => {
                    // Bash keeps `'` literal in "${x:-'d'}" but still matches
                    // braces past it: "${x:-'}'}" is `'}'`. NUL-escape braces in
                    // the span so the parser does not close the operand early.
                    let ansi_c = content.ends_with('$') && !self.here_doc;
                    if self.here_doc && content.ends_with('$') {
                        content.pop();
                        content.push_str("\x00$");
                    }
                    content.push('\'');
                    self.advance();
                    while let Some(q) = self.peek_char() {
                        // The quotes are text here, so what is between them
                        // expands as in the rest of the string.
                        if !ansi_c && subscript == 0 {
                            match q {
                                '`' => {
                                    self.read_dquote_backtick_into(content, true);
                                    continue;
                                }
                                '\\' => {
                                    self.advance();
                                    if self.peek_char() == Some('\'') {
                                        // The quote ends the span.
                                        content.push('\\');
                                        continue;
                                    }
                                    self.push_dquote_escape(content);
                                    continue;
                                }
                                '$' => {
                                    self.advance();
                                    match self.peek_char() {
                                        Some('{') => {
                                            self.advance();
                                            content.push_str("${");
                                            self.read_nested_param_expansion(content, depth + 1)?;
                                        }
                                        Some('(') => {
                                            self.advance();
                                            content.push_str("$(");
                                            self.read_command_subst_into(content);
                                        }
                                        // Not the start of `$'...'`.
                                        Some('\'') => content.push_str("\x00$"),
                                        _ => content.push('$'),
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        self.advance();
                        if matches!(q, '{' | '}') {
                            content.push('\x00');
                        }
                        // Only the plain `'...'` span needs the sentinel. An
                        // ANSI-C `$'...'` span is decoded again downstream and
                        // that decode does not consume the literal sentinel, so
                        // escaping there leaked a raw NUL into the value
                        // (`"${x:-$'A<1f>B'}"` became `A\0<1f>B`); its markers
                        // already survive unescaped. The plain span is not
                        // decoded again, so without the sentinel it lost them
                        // (`"${x:-'A<1f>B'}"` became `'AB'`).
                        if ansi_c {
                            content.push(q);
                        } else {
                            push_literal_char(content, q);
                        }
                        if ansi_c && q == '\\' {
                            if let Some(n) = self.peek_char() {
                                self.advance();
                                content.push(n);
                            }
                        } else if q == '\'' {
                            break;
                        }
                    }
                }
                '\\' => {
                    self.advance();
                    if subscript == 0 {
                        self.push_dquote_escape(content);
                        continue;
                    }
                    match self.advance() {
                        Some(n @ ('$' | '"' | '}')) => {
                            content.push('\x00');
                            content.push(n);
                        }
                        Some(n @ ('\\' | '`')) => content.push(n),
                        // Line continuation.
                        Some('\n') => {}
                        Some(n) => {
                            content.push('\\');
                            content.push(n);
                        }
                        None => content.push('\\'),
                    }
                }
                '`' => self.read_dquote_backtick_into(content, true),
                '$' => {
                    content.push('$');
                    self.advance();
                    if self.peek_char() == Some('(') {
                        content.push('(');
                        self.advance();
                        self.read_command_subst_into(content);
                    } else if self.peek_char() == Some('{') {
                        if depth >= self.max_subst_depth {
                            return Err("parameter expansion nesting too deep".to_string());
                        }
                        depth += 1;
                        content.push('{');
                        self.advance();
                        starts.push(content.len());
                    }
                }
                _ => {
                    if subscript > 0 {
                        content.push(c);
                    } else {
                        push_literal_char(content, c);
                    }
                    self.advance();
                }
            }
        }
        if depth >= open {
            self.unclosed(UNCLOSED_PARAMETER);
        }
        Ok(())
    }

    /// The text after a backslash in the operand of a double-quoted `${...}`:
    /// `$`, `` ` ``, `"`, `\` and `}` lose the backslash and stay literal.
    fn push_dquote_escape(&mut self, content: &mut String) {
        match self.advance() {
            Some(n @ ('$' | '`' | '"' | '\\' | '}')) => {
                content.push('\x00');
                content.push(n);
            }
            // Line continuation.
            Some('\n') => {}
            Some('{') => content.push_str("\\\x00{"),
            Some(n) => {
                content.push('\\');
                push_literal_char(content, n);
            }
            None => content.push('\\'),
        }
    }

    /// Backslash handling in an unquoted heredoc body, as in double quotes
    /// but without `"`: `\$`, `` \` `` and `\\` become literal characters (NUL
    /// sentinel for `parse_word`), `\<newline>` joins lines, and any other
    /// backslash is kept. `${...}` is read as in double quotes, `$(...)` is
    /// copied for its own parser and backticks become `$(...)`.
    pub(super) fn heredoc_body_escapes(content: &str, max_subst_depth: usize) -> String {
        // `\u{1e}`/`\u{1f}` are `parse_word`'s quote-boundary markers, so a
        // body byte that spells one has to leave here behind the NUL sentinel
        // or it is read as a marker and dropped. See `push_literal_char`.
        if !content.contains(['\\', '`', '\u{1e}', '\u{1f}'])
            && !content.contains("$'")
            && !content.contains("${")
        {
            return content.to_string();
        }
        let mut lexer = Lexer::with_max_subst_depth(content, max_subst_depth);
        lexer.here_doc = true;
        let mut out = String::with_capacity(content.len());
        while let Some(c) = lexer.advance() {
            match c {
                '\\' => match lexer.peek_char() {
                    Some(n @ ('$' | '`' | '\\')) => {
                        lexer.advance();
                        out.push('\x00');
                        out.push(n);
                    }
                    Some('\n') => {
                        lexer.advance();
                    }
                    _ => out.push('\\'),
                },
                '$' => match lexer.peek_char() {
                    // `$'...'` is not ANSI-C quoting in a here-document.
                    Some('\'') => out.push_str("\x00$"),
                    Some('(') => {
                        lexer.advance();
                        out.push_str("$(");
                        lexer.read_command_subst_into(&mut out);
                    }
                    Some('{') => {
                        lexer.advance();
                        out.push_str("${");
                        // An open end is left for `parse_word` to judge.
                        let _ = lexer.read_param_expansion_into(&mut out);
                    }
                    _ => out.push('$'),
                },
                '`' => super::backtick_as_subst(
                    &mut std::iter::from_fn(|| lexer.advance()).peekable(),
                    &mut out,
                ),
                _ => push_literal_char(&mut out, c),
            }
        }
        out
    }

    /// Check if { is followed by whitespace (brace group start)
    fn is_brace_group_start(&self) -> bool {
        let mut chars = self.lookahead();
        // Skip the opening {
        if chars.next() != Some('{') {
            return false;
        }
        // If next char is whitespace or newline, it's a brace group
        matches!(chars.next(), Some(' ') | Some('\t') | Some('\n') | None)
    }

    /// Whether the `}` at the cursor is a word of its own, and so the
    /// reserved word that closes a brace group.
    ///
    /// Mirrors [`Self::is_brace_group_start`] for the opening side. bash's
    /// metacharacters are space, tab, newline, `|`, `&`, `;`, `(`, `)`, `<`
    /// and `>`; `}` is not among them, so it delimits a word only when a
    /// metacharacter or EOF already follows it.
    fn right_brace_stands_alone(&self) -> bool {
        let mut chars = self.lookahead();
        if chars.next() != Some('}') {
            return false;
        }
        match chars.next() {
            None => true,
            Some(c) => matches!(
                c,
                ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>'
            ),
        }
    }

    /// Read a word starting with [ (glob bracket expression like [abc] or [a-z])
    /// The opening [ has already been consumed
    fn read_bracket_word(&mut self) -> Option<Token> {
        let mut word = String::from("[");

        // Read until we find the closing ]. A metacharacter ends the word
        // first: `[bin;` is the word `[bin`, not a bracket expression.
        while let Some(ch) = self.peek_char() {
            if matches!(ch, ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>') {
                break;
            }
            if matches!(ch, '"' | '\'' | '$' | '`') {
                // `[hello"]"`, `[$(echo abc)]`: quotes and expansions are
                // read as in any word (a quoted `]` closes nothing).
                return self.read_word_starting_with(&word);
            }
            if ch == '(' && word.ends_with(['@', '?', '*', '+', '!']) {
                // `[+(])`: an extglob group inside the brackets.
                let mut depth = 0usize;
                while let Some(c) = self.peek_char() {
                    if c == '\n' {
                        break;
                    }
                    // A marker is never `(` or `)`, so depth counting is
                    // unaffected by the sentinel this may add.
                    push_literal_char(&mut word, c);
                    self.advance();
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }
            // Parentheses delimit words outside extglobs. In particular,
            // `[()` is a function definition, not one bracket-pattern word.
            if matches!(ch, '(' | ')') {
                break;
            }
            push_literal_char(&mut word, ch);
            self.advance();
            if ch == ']' {
                break;
            }
        }

        // Continue reading any remaining word characters (e.g., [abc]def)
        while let Some(ch) = self.peek_char() {
            if matches!(ch, '"' | '\'' | '$' | '`') {
                // A quoted or expanded tail stays in the same word:
                // `[k]="v w"` or `[k]=`cmd arg`` in a compound array is one
                // element.
                return self.read_word_starting_with(&word);
            } else if self.is_word_char(ch) || matches!(ch, '{' | '}') {
                // Braces are word text too (`[k]=v{1,2}`, `[ab]{x,y}`).
                push_literal_char(&mut word, ch);
                self.advance();
            } else {
                break;
            }
        }

        Some(Token::Word(word))
    }

    /// Read the body of `(( ... ))` as written, after the opening `((`,
    /// through the matching `))` (consumed, not returned). Parentheses nest;
    /// quoted text is kept verbatim. Bash reads the arithmetic command this
    /// way, so `<<` is a shift and spacing survives for `type`. Returns
    /// `None` when input ends first.
    pub fn read_dparen_body(&mut self) -> Option<String> {
        self.read_dparen_body_checked().ok()
    }

    /// [`Self::read_dparen_body`], telling why it failed: `Err(true)` when
    /// a `)` closed the inner `(` alone (`((cmd) )`), which bash reads as
    /// nested subshells; `Err(false)` when input ran out.
    pub fn read_dparen_body_checked(&mut self) -> Result<String, bool> {
        let mut body = String::new();
        let mut depth = 0usize;
        while let Some(c) = self.advance() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 && self.peek_char() == Some(')') => {
                    self.advance();
                    return Ok(body);
                }
                ')' if depth == 0 => return Err(true),
                ')' => depth -= 1,
                '\\' => {
                    body.push(c);
                    if let Some(n) = self.advance() {
                        body.push(n);
                    }
                    continue;
                }
                '\'' | '"' => {
                    body.push(c);
                    while let Some(n) = self.advance() {
                        body.push(n);
                        if n == c {
                            break;
                        }
                        if n == '\\'
                            && c == '"'
                            && let Some(e) = self.advance()
                        {
                            body.push(e);
                        }
                    }
                    continue;
                }
                _ => {}
            }
            body.push(c);
        }
        Err(false)
    }

    /// Read the raw source of a `[[ ... =~ REGEX ]]` operand, as bash does:
    /// one word that ends at unquoted whitespace or `;&<>` outside
    /// parentheses. Inside parentheses spaces belong to the regex; `|` and
    /// `#` are ordinary characters (`^(#+) (.+)$`, `x|y`). Quotes and
    /// backslashes are kept verbatim for the caller to interpret. Returns
    /// `None` when no operand follows.
    pub fn read_cond_regex(&mut self) -> Option<String> {
        self.read_cond_regex_checked().0
    }

    /// [`Self::read_cond_regex`], also telling whether input ran out inside
    /// an unclosed `(` group (bash: `unexpected EOF while looking for
    /// matching `)'`).
    pub(crate) fn read_cond_regex_checked(&mut self) -> (Option<String>, bool) {
        while matches!(self.peek_char(), Some(' ' | '\t')) {
            self.advance();
        }
        let mut raw = String::new();
        let mut depth = 0usize;
        while let Some(ch) = self.peek_char() {
            if depth == 0 {
                if matches!(ch, ' ' | '\t' | '\n' | ';' | '&' | '<' | '>') {
                    break;
                }
                if ch == ')' {
                    break;
                }
                if ch == '|' {
                    // `||` ends the operand; a lone `|` is alternation.
                    let mut ahead = self.lookahead();
                    ahead.next();
                    if self.reinject_buf.is_empty() && ahead.peek() == Some(&'|') {
                        break;
                    }
                }
            }
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                '\n' => {} // only reachable inside parentheses
                _ => {}
            }
            raw.push(ch);
            self.advance();
            match ch {
                '\\' => {
                    if let Some(next) = self.peek_char() {
                        raw.push(next);
                        self.advance();
                    }
                }
                '\'' => {
                    while let Some(c) = self.advance() {
                        raw.push(c);
                        if c == '\'' {
                            break;
                        }
                    }
                }
                '"' => {
                    while let Some(c) = self.advance() {
                        raw.push(c);
                        if c == '\\' {
                            if let Some(n) = self.advance() {
                                raw.push(n);
                            }
                        } else if c == '"' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        ((!raw.is_empty()).then_some(raw), depth > 0)
    }

    fn is_word_char(&self, ch: char) -> bool {
        !matches!(
            ch,
            ' ' | '\t' | '\n' | ';' | '|' | '&' | '>' | '<' | '(' | ')' | '{' | '}' | '\'' | '"'
        )
        // `#` is a word char: it starts a comment only at the start of a
        // word (`echo a#b` prints `a#b`), handled in `next_token_inner`.
    }

    /// Read here document content until the delimiter line is found.
    /// When `strip_tabs` is true (for `<<-`), leading tabs on the delimiter line
    /// are stripped before comparing.
    pub fn read_heredoc(&mut self, delimiter: &str) -> String {
        self.read_heredoc_with_strip(delimiter, false)
    }

    /// Read here document content with optional leading-tab stripping on the
    /// delimiter match (for `<<-`).
    pub fn read_heredoc_with_strip(&mut self, delimiter: &str, strip_tabs: bool) -> String {
        self.read_heredoc_with_strip_metered(delimiter, strip_tabs)
            .0
    }

    /// Read here document content and report rest-of-line work for parser fuel.
    /// THREAT[TM-DOS-064]: Long heredoc command-line suffixes are re-injected so
    /// list/pipeline tokens after `<<EOF` stay visible. Charging the suffix length
    /// to parser fuel prevents chained heredocs from repeatedly copying suffixes
    /// outside resource accounting.
    pub(crate) fn read_heredoc_with_strip_metered(
        &mut self,
        delimiter: &str,
        strip_tabs: bool,
    ) -> (String, usize) {
        let mut content = String::new();
        let mut current_line = String::new();

        // Save rest of current line (after the delimiter token on the command line).
        // For `cat <<EOF | sort`, this captures ` | sort` so the parser can
        // tokenize the pipe and subsequent command after the heredoc body.
        //
        // Quoted strings may span multiple lines (e.g., `cat <<EOF; echo "two\nthree"`),
        // so we track quoting state and continue across newlines until quotes close.
        let rest_start = self.position;
        let mut rest_of_line = String::new();
        let mut in_double_quote = false;
        let mut in_single_quote = false;
        while let Some(ch) = self.peek_char() {
            self.advance();
            if ch == '\n' && !in_double_quote && !in_single_quote {
                break;
            }
            if ch == '"' && !in_single_quote {
                in_double_quote = !in_double_quote;
            } else if ch == '\'' && !in_double_quote {
                in_single_quote = !in_single_quote;
            } else if ch == '\\' && !in_single_quote && self.peek_char() == Some('\n') {
                // `\<newline>` continues the command line: the body starts
                // after the logical line (`cat <<EOF \` / `; echo two`).
                self.advance();
                continue;
            } else if ch == '\\' && !in_single_quote {
                // Escaped char (outside single quotes) — skip the next char too
                rest_of_line.push(ch);
                if let Some(next) = self.peek_char() {
                    rest_of_line.push(next);
                    self.advance();
                }
                continue;
            }
            rest_of_line.push(ch);
        }
        let alias_rest = self.detach_alias_text();

        // Read lines until we find the delimiter
        loop {
            match self.peek_char() {
                Some('\n') => {
                    self.advance();
                    // Check if current line matches delimiter.
                    // For `<<-`, strip leading tabs from the delimiter line.
                    let line_for_match: &str = if strip_tabs {
                        current_line.trim_start_matches('\t')
                    } else {
                        &current_line
                    };
                    if line_for_match == delimiter {
                        break;
                    }
                    content.push_str(&current_line);
                    content.push('\n');
                    current_line.clear();
                }
                Some(ch) => {
                    current_line.push(ch);
                    self.advance();
                }
                None => {
                    // End of input - check last line (strip tabs for `<<-`)
                    let line_for_match: &str = if strip_tabs {
                        current_line.trim_start_matches('\t')
                    } else {
                        &current_line
                    };
                    if line_for_match == delimiter {
                        break;
                    }
                    if !current_line.is_empty() {
                        // bash ends the last line itself.
                        content.push_str(&current_line);
                        content.push('\n');
                    }
                    break;
                }
            }
        }

        // Re-inject saved rest-of-line so subsequent tokens (pipes, commands, etc.)
        // are visible to the parser. Add a newline so the tokenizer sees the line break.
        // The line break always comes back: it ends the command even when
        // nothing followed the delimiter (`cat <<A <<B`).
        let rest_of_line_chars = rest_of_line.chars().count();
        // Re-read the line from where it was first read (see `advance`).
        self.heredoc_resume = Some(self.position);
        self.position = rest_start;
        for ch in rest_of_line.chars() {
            self.reinject_buf.push_back(ch);
        }
        self.reinject_buf.push_back('\n');
        self.reinject_buf.extend(alias_rest);

        (content, rest_of_line_chars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_glob_markers_do_not_split_sentinel_pairs() {
        assert_eq!(
            Lexer::escape_glob_metas_in_quoted_ranges("*\x00\x00*", &[(0, 3)]),
            "\x1e\\*\x00\x00\x1f*"
        );
        assert_eq!(
            Lexer::escape_glob_metas_in_quoted_ranges("*\x00\x1fx", &[(0, 3)]),
            "\x1e\\*\x00\x1f\x1fx"
        );
        let quoted = "\x00\x00$(printf '*')";
        assert_eq!(
            Lexer::escape_glob_metas_in_quoted_ranges(&format!("{quoted}*"), &[(0, quoted.len())]),
            format!("\x1e{quoted}\x1f*")
        );
    }

    #[test]
    fn test_simple_words() {
        let mut lexer = Lexer::new("echo hello world");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("hello".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("world".to_string())));
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_single_quoted_string() {
        let mut lexer = Lexer::new("echo 'hello world'");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        // Single-quoted strings return LiteralWord (no variable expansion)
        assert_eq!(
            lexer.next_token(),
            Some(Token::LiteralWord("hello world".to_string()))
        );
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_double_quoted_string() {
        let mut lexer = Lexer::new("echo \"hello world\"");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(
            lexer.next_token(),
            Some(Token::QuotedWord("hello world".to_string()))
        );
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_mixed_quote_empty_continuations_do_not_emit_quadratic_markers() {
        let mut script = String::from("\"a\"");
        for _ in 0..512 {
            script.push_str("\"\"");
        }
        script.push_str("$x");

        let mut lexer = Lexer::new(&script);
        assert_eq!(
            lexer.next_token(),
            Some(Token::Word("\u{1e}a\u{1f}\u{1e}\u{1f}$x".to_string()))
        );
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_single_quoted_then_double_quoted_expansion_is_parsed() {
        // `'a'"$1"` must expand `$1`, not stay a literal word.
        let mut lexer = Lexer::new("'a\\b'\"$1\"");
        assert_eq!(
            lexer.next_token(),
            Some(Token::QuotedWord(
                "\u{1e}a\\b\u{1f}\u{1e}$1\u{1f}".to_string()
            ))
        );
        // No expansion: still one literal word.
        let mut lexer = Lexer::new("'a$'\"b\"");
        assert_eq!(
            lexer.next_token(),
            Some(Token::LiteralWord("a$b".to_string()))
        );
    }

    #[test]
    fn test_empty_quoted_beside_at_keeps_marker_pair() {
        let mut lexer = Lexer::new("\"$@\"\"\"");
        assert_eq!(
            lexer.next_token(),
            Some(Token::Word("\u{1e}$@\u{1f}\u{1e}\u{1f}".to_string()))
        );
        let mut lexer = Lexer::new("''\"$@\"");
        assert_eq!(
            lexer.next_token(),
            Some(Token::Word("\u{1e}\u{1f}\u{1e}$@\u{1f}".to_string()))
        );
        // No expansion: plain quoted word.
        let mut lexer = Lexer::new("\"a\"\"\"");
        assert_eq!(lexer.next_token(), Some(Token::QuotedWord("a".to_string())));
    }

    #[test]
    fn test_double_quoted_nested_param_expansion_depth_limit() {
        let mut lexer = Lexer::with_max_subst_depth("\"${a:-${b:-${c}}}\"", 2);

        match lexer.next_token() {
            Some(Token::Error(msg)) => assert!(
                msg.contains("parameter expansion nesting too deep"),
                "expected parameter expansion depth error, got: {msg}"
            ),
            other => panic!("expected depth error token, got: {other:?}"),
        }
    }

    #[test]
    fn test_double_quoted_nested_param_expansion_at_limit() {
        let mut lexer = Lexer::with_max_subst_depth("\"${a:-${b}}\"", 2);

        assert_eq!(
            lexer.next_token(),
            Some(Token::QuotedWord("${a:-${b}}".to_string()))
        );
    }

    #[test]
    fn test_single_quoted_segment_in_word_escapes_dollar() {
        let mut lexer = Lexer::new("echo foo'$(id)'");
        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(
            lexer.next_token(),
            // Quote markers bound the single-quoted span; `(`/`)` inside it
            // make the word quoted-literal.
            Some(Token::QuotedWord("foo\u{1e}\x00$(id)\u{1f}".to_string()))
        );
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_single_quoted_word_continuation_decodes_escaped_dollar() {
        let mut lexer = Lexer::new(r#"echo 'x'"\$HOME""#);
        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(
            lexer.next_token(),
            Some(Token::LiteralWord("x$HOME".to_string()))
        );
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_operators() {
        let mut lexer = Lexer::new("a | b && c || d; e &");

        assert_eq!(lexer.next_token(), Some(Token::Word("a".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Pipe));
        assert_eq!(lexer.next_token(), Some(Token::Word("b".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::And));
        assert_eq!(lexer.next_token(), Some(Token::Word("c".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Or));
        assert_eq!(lexer.next_token(), Some(Token::Word("d".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Semicolon));
        assert_eq!(lexer.next_token(), Some(Token::Word("e".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Background));
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_redirects() {
        let mut lexer = Lexer::new("a > b >> c < d << e <<< f");

        assert_eq!(lexer.next_token(), Some(Token::Word("a".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::RedirectOut));
        assert_eq!(lexer.next_token(), Some(Token::Word("b".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::RedirectAppend));
        assert_eq!(lexer.next_token(), Some(Token::Word("c".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::RedirectIn));
        assert_eq!(lexer.next_token(), Some(Token::Word("d".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::HereDoc));
        assert_eq!(lexer.next_token(), Some(Token::Word("e".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::HereString));
        assert_eq!(lexer.next_token(), Some(Token::Word("f".to_string())));
    }

    #[test]
    fn test_comment() {
        let mut lexer = Lexer::new("echo hello # this is a comment\necho world");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("hello".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Newline));
        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("world".to_string())));
    }

    #[test]
    fn test_variable_words() {
        let mut lexer = Lexer::new("echo $HOME $USER");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("$HOME".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("$USER".to_string())));
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_pipeline_tokens() {
        let mut lexer = Lexer::new("echo hello | cat");

        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("hello".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Pipe));
        assert_eq!(lexer.next_token(), Some(Token::Word("cat".to_string())));
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_read_heredoc() {
        // Simulate state after reading "cat <<EOF" - positioned at newline before content
        let mut lexer = Lexer::new("\nhello\nworld\nEOF");
        let content = lexer.read_heredoc("EOF");
        assert_eq!(content, "hello\nworld\n");
    }

    #[test]
    fn test_read_heredoc_single_line() {
        let mut lexer = Lexer::new("\ntest\nEOF");
        let content = lexer.read_heredoc("EOF");
        assert_eq!(content, "test\n");
    }

    #[test]
    fn test_read_heredoc_full_scenario() {
        // Full scenario: "cat <<EOF\nhello\nworld\nEOF"
        let mut lexer = Lexer::new("cat <<EOF\nhello\nworld\nEOF");

        // Parser would read these tokens
        assert_eq!(lexer.next_token(), Some(Token::Word("cat".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::HereDoc));
        assert_eq!(lexer.next_token(), Some(Token::Word("EOF".to_string())));

        // Now read heredoc content
        let content = lexer.read_heredoc("EOF");
        assert_eq!(content, "hello\nworld\n");
    }

    #[test]
    fn test_read_heredoc_with_redirect() {
        // Rest-of-line (> file.txt) is re-injected into the lexer buffer
        let mut lexer = Lexer::new("cat <<EOF > file.txt\nhello\nEOF");
        assert_eq!(lexer.next_token(), Some(Token::Word("cat".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::HereDoc));
        assert_eq!(lexer.next_token(), Some(Token::Word("EOF".to_string())));
        let content = lexer.read_heredoc("EOF");
        assert_eq!(content, "hello\n");
        // The redirect tokens are now available from the lexer
        assert_eq!(lexer.next_token(), Some(Token::RedirectOut));
        assert_eq!(
            lexer.next_token(),
            Some(Token::Word("file.txt".to_string()))
        );
    }

    #[test]
    fn test_read_heredoc_requires_exact_delimiter_match() {
        let mut lexer = Lexer::new("\nhello\n EOF\nEOF\n");
        let content = lexer.read_heredoc("EOF");
        assert_eq!(content, "hello\n EOF\n");
    }

    #[test]
    fn test_assoc_compound_assignment() {
        // m=([foo]="bar") lexes like any compound: the parser collects the
        // element tokens between the parentheses.
        let mut lexer = Lexer::new(r#"m=([foo]="bar")"#);
        assert_eq!(lexer.next_token(), Some(Token::Word("m=".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::LeftParen));
        assert!(matches!(lexer.next_token(), Some(Token::Word(_))));
        assert_eq!(lexer.next_token(), Some(Token::RightParen));
        assert_eq!(lexer.next_token(), None);
    }

    #[test]
    fn test_indexed_array_not_collapsed() {
        // arr=("hello world") should NOT be collapsed — parser handles
        // quoted elements token-by-token via the LeftParen path
        let mut lexer = Lexer::new(r#"arr=("hello world")"#);
        assert_eq!(lexer.next_token(), Some(Token::Word("arr=".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::LeftParen));
    }

    /// Regression test for fuzz crash: single digit at EOF should not panic
    /// (crash-13c5f6f887a11b2296d67f9857975d63b205ac4b)
    #[test]
    fn test_digit_at_eof_no_panic() {
        // A lone digit with no following redirect operator must not panic
        let mut lexer = Lexer::new("2");
        let token = lexer.next_token();
        assert!(token.is_some());
    }

    /// Issue #599: Nested ${...} inside unquoted ${...} must be a single token.
    #[test]
    fn test_nested_brace_expansion_single_token() {
        // ${arr[${#arr[@]} - 1]} should be ONE word token, not split at inner }
        let mut lexer = Lexer::new("${arr[${#arr[@]} - 1]}");
        let token = lexer.next_token();
        assert_eq!(
            token,
            Some(Token::Word("${arr[${#arr[@]} - 1]}".to_string()))
        );
        // No more tokens — everything was consumed
        assert_eq!(lexer.next_token(), None);
    }

    /// Simple ${var} still works after brace depth change.
    #[test]
    fn test_simple_brace_expansion_unchanged() {
        let mut lexer = Lexer::new("${foo}");
        assert_eq!(lexer.next_token(), Some(Token::Word("${foo}".to_string())));
        assert_eq!(lexer.next_token(), None);
    }

    /// `}` is a reserved word, not a metacharacter: it stays inside the word
    /// unless a metacharacter or EOF follows it.
    #[test]
    fn close_brace_does_not_split_a_word() {
        for src in ["a}b", "a}", "}b", "}}", "a}b}c", "a}{b"] {
            let mut lexer = Lexer::new(src);
            assert_eq!(
                lexer.next_token(),
                Some(Token::Word(src.to_string())),
                "{src:?} should lex as one word"
            );
            assert_eq!(lexer.next_token(), None, "{src:?} left trailing tokens");
        }
    }

    /// Standing alone, it is still the reserved word that closes a group.
    #[test]
    fn lone_close_brace_is_the_reserved_word() {
        for src in ["}", "} ", "};", "}\n", "})", "}|", "}&", "}<", "}>"] {
            let mut lexer = Lexer::new(src);
            assert_eq!(
                lexer.next_token(),
                Some(Token::RightBrace),
                "{src:?} should open with RightBrace"
            );
        }
    }

    /// The closing token of a brace group survives, whether or not a space
    /// precedes it.
    #[test]
    fn brace_group_still_lexes_as_a_group() {
        let mut lexer = Lexer::new("{ echo hi; }");
        assert_eq!(lexer.next_token(), Some(Token::LeftBrace));
        assert_eq!(lexer.next_token(), Some(Token::Word("echo".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Word("hi".to_string())));
        assert_eq!(lexer.next_token(), Some(Token::Semicolon));
        assert_eq!(lexer.next_token(), Some(Token::RightBrace));
        assert_eq!(lexer.next_token(), None);
    }
}
