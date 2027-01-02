//! Parser module for Bashkit
//!
//! Implements a recursive descent parser for bash scripts.
//!
//! # Design Notes
//!
//! Substitution parsers share the enclosing AST depth and start time. Keep child
//! parsers heap-owned and nonrecursive AST assembly out of recursive frames so
//! the hard depth ceiling is safe on default 2 MiB test-thread stacks (TM-DOS-044).
//!
//! Reserved words (like `done`, `fi`, `then`) are only treated as special in command
//! position - when they would start a command. In argument position, they are regular
//! words. The termination of compound commands is handled by `parse_compound_list_until`
//! which checks for terminators BEFORE parsing each command.
//!
//! Grammar errors are worded the way bash words them, by the token the parse
//! stopped at (see `Parser::error`): `syntax error near unexpected token
//! `fi'`, or `syntax error: unexpected end of file` reported on the line after
//! the last when the input ran out inside a construct.

// Parser uses chars().next().unwrap() after validating character presence.
// This is safe because we check bounds before accessing.
#![allow(clippy::unwrap_used)]

mod ast;
pub mod budget;
mod lexer;
mod print_cmd;
mod raw;
mod span;
mod subst_scan;
mod tokens;
mod tree_size;

pub use ast::*;
pub use budget::{BudgetError, validate as validate_budget};
use lexer::CondRegexPiece;
pub use lexer::{Lexer, SpannedToken};
pub use print_cmd::function_string;
pub(crate) use print_cmd::word_text;
pub use span::{Position, Span};
pub(crate) use tree_size::TreeSize;

use crate::error::{Error, Result};
use crate::limits::LimitExceeded;
use crate::time_compat::Instant;
use raw::{heredoc_eof_from_raw, single_quote, split_raw_words};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Shell state that changes how text parses, taken from the interpreter
/// when a parse starts (bash reads and parses a line at a time, so an
/// `alias` or `shopt -s extglob` affects the lines after it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParseOptions {
    /// Aliases to expand (`shopt -s expand_aliases` on); `None` when off.
    pub aliases: Option<Arc<HashMap<String, String>>>,
    /// `shopt -s extglob`: `!(` starts a pattern group, not `!` + subshell.
    pub extglob: bool,
}

/// Default maximum AST depth (matches ExecutionLimits default)
pub(crate) const DEFAULT_MAX_AST_DEPTH: usize = 100;

/// Hard cap on AST depth to prevent stack overflow even if caller misconfigures limits.
/// THREAT[TM-DOS-022]: Protects against deeply nested input attacks where
/// a large max_depth setting allows recursion deep enough to overflow the native stack.
/// This cap cannot be overridden by the caller.
///
/// Set conservatively to avoid stack overflow on tokio's blocking threads (default 2MB
/// stack in debug builds). Each parser recursion level uses ~4-8KB of stack in debug
/// mode. 100 levels × ~8KB = ~800KB, well within 2MB.
/// In release builds this could safely be higher, but we use one value for consistency.
pub(crate) const HARD_MAX_AST_DEPTH: usize = 100;

/// Default maximum parser operations (matches ExecutionLimits default)
pub(crate) const DEFAULT_MAX_PARSER_OPERATIONS: usize = 100_000;

/// Parser for bash scripts.
pub struct Parser<'a> {
    input: &'a str,
    lexer: Lexer<'a>,
    current_token: Option<tokens::Token>,
    /// Span of the current token
    current_span: Span,
    /// Lookahead token for function parsing
    peeked_token: Option<SpannedToken>,
    /// Source text of the current word token (only inside function bodies).
    current_raw: Option<String>,
    /// Nesting depth of function definitions being parsed; word source text
    /// is captured while it is non-zero.
    function_depth: usize,
    /// Maximum allowed AST nesting depth
    max_depth: usize,
    /// Current nesting depth
    current_depth: usize,
    /// Remaining fuel for parsing operations (shared with nested `$(...)` parsers).
    fuel: Cell<usize>,
    /// Maximum fuel (for error reporting)
    max_fuel: usize,
    /// Optional parser timeout enforced via cooperative checks in `tick`.
    timeout: Option<Duration>,
    /// Parse start time used with `timeout`.
    started_at: Instant,
    /// A syntax error raised inside `parse_word`, which is infallible because
    /// it is also reachable from the interpreter's lazy expansion path. Set
    /// when a `$(...)` body fails to parse; `parse_script` converts it into a
    /// hard parse error so the script is rejected the way bash rejects it.
    deferred_error: Cell<Option<Error>>,
    /// The returned error came from (or coexisted with) a deferred `$(...)`
    /// error, whose position is unreliable; see [`Parser::parse_recovering`].
    error_was_deferred: bool,
    /// Line the top-level command being parsed starts on; on failure, only
    /// commands that ended on earlier lines are runnable.
    failed_command_line: usize,
    /// Aggregate request budget shared by every child parser.
    execution_budget: Option<crate::limits::ExecutionBudget>,
    /// Shell options that change parsing (aliases, extglob).
    options: ParseOptions,
    /// The current token is a word with no quoting (alias candidate).
    current_plain: bool,
    /// The current token follows a blank-ending alias value.
    current_after_blank: bool,
    /// End offset of the token consumed last: a token that starts there
    /// touches it (`x<(true)` is one word, see `join_adjacent_word`).
    prev_token_end: usize,
    /// The next `parse_command_list` call reads a top-level command: a
    /// newline after `;` or `&` ends it, as bash's reader ends a line.
    top_level_list: bool,
    /// Byte offset and line where each top-level command starts.
    top_starts: Vec<(usize, usize)>,
    /// Offset and line of the top-level command being parsed.
    failed_command_start: (usize, usize),
}

/// Error token of an array assignment that the input ends in.
const UNCLOSED_ARRAY: &str = "unterminated array";

impl<'a> Parser<'a> {
    /// Create a new parser for the given input.
    pub fn new(input: &'a str) -> Self {
        Self::with_limits(input, DEFAULT_MAX_AST_DEPTH, DEFAULT_MAX_PARSER_OPERATIONS)
    }

    /// Create a new parser with a custom maximum AST depth.
    pub fn with_max_depth(input: &'a str, max_depth: usize) -> Self {
        Self::with_limits(input, max_depth, DEFAULT_MAX_PARSER_OPERATIONS)
    }

    /// Create a new parser with a custom fuel limit.
    pub fn with_fuel(input: &'a str, max_fuel: usize) -> Self {
        Self::with_limits(input, DEFAULT_MAX_AST_DEPTH, max_fuel)
    }

    /// Create a new parser with custom depth and fuel limits.
    ///
    /// THREAT[TM-DOS-022]: `max_depth` is clamped to `HARD_MAX_AST_DEPTH` (100)
    /// to prevent stack overflow from misconfiguration. Even if the caller passes
    /// `max_depth = 1_000_000`, the parser will cap it at 100.
    pub fn with_limits(input: &'a str, max_depth: usize, max_fuel: usize) -> Self {
        Self::with_limits_and_timeout(input, max_depth, max_fuel, None)
    }

    /// Create a new parser with custom limits and optional timeout.
    pub fn with_limits_and_timeout(
        input: &'a str,
        max_depth: usize,
        max_fuel: usize,
        timeout: Option<Duration>,
    ) -> Self {
        let mut lexer = Lexer::with_max_subst_depth(input, max_depth.min(HARD_MAX_AST_DEPTH));
        let spanned = lexer.next_spanned_token();
        let (current_token, current_span) = match spanned {
            Some(st) => (Some(st.token), st.span),
            None => (None, Span::new()),
        };
        // The first token was lexed before any alias table was attached:
        // it is plain when it reads exactly as its source text.
        let current_plain = matches!(&current_token, Some(tokens::Token::Word(w))
            if input.get(current_span.start.offset..current_span.end.offset) == Some(w.as_str()));
        Self {
            input,
            lexer,
            current_token,
            current_span,
            peeked_token: None,
            current_raw: None,
            function_depth: 0,
            max_depth: max_depth.min(HARD_MAX_AST_DEPTH),
            current_depth: 0,
            fuel: Cell::new(max_fuel),
            max_fuel,
            timeout,
            started_at: Instant::now(),
            deferred_error: Cell::new(None),
            error_was_deferred: false,
            failed_command_line: 0,
            execution_budget: None,
            // Without shell options every extglob group lexes as one.
            options: ParseOptions {
                aliases: None,
                extglob: true,
            },
            current_plain,
            current_after_blank: false,
            prev_token_end: usize::MAX,
            top_level_list: false,
            top_starts: Vec::new(),
            failed_command_start: (0, 1),
        }
    }

    /// Parse with the shell's alias table and `extglob` setting.
    pub fn with_options(mut self, options: ParseOptions) -> Self {
        self.set_options(options);
        self
    }

    fn set_options(&mut self, options: ParseOptions) {
        self.lexer.set_track_plain(options.aliases.is_some());
        self.lexer.set_extglob_bang(options.extglob);
        self.options = options;
    }

    /// Count lines from `line` (text taken from later in a larger source).
    pub(crate) fn starting_at_line(mut self, line: usize) -> Self {
        let shift = line.saturating_sub(1);
        if shift > 0 {
            self.lexer.shift_lines(shift);
            self.current_span.start.line += shift;
            self.current_span.end.line += shift;
        }
        self
    }

    /// Expand an alias named by the current word, if it is one: its value
    /// is read in place of the word (bash `alias_expand_token`).
    /// THREAT[TM-DOS-030]: each expansion is charged to parser fuel by its
    /// length, so chains of blank-ending aliases cannot grow without bound.
    fn try_expand_alias(&mut self) -> bool {
        let Some(aliases) = self.options.aliases.as_ref() else {
            return false;
        };
        let Some(tokens::Token::Word(w)) = &self.current_token else {
            return false;
        };
        if !self.current_plain || self.peeked_token.is_some() || self.lexer.alias_active(w) {
            return false;
        }
        let Some(text) = aliases.get(w.as_str()) else {
            return false;
        };
        let text = text.clone();
        let name = w.clone();
        if let Err(e) = self.tick_units(text.len() + 1) {
            self.deferred_error.set(Some(e));
            return false;
        }
        self.lexer.push_alias(&name, &text);
        self.advance_token();
        true
    }

    /// Expand aliases in command position (also through values that name
    /// another alias: `alias FOR2='FOR1 '`).
    fn expand_command_alias(&mut self) {
        if self.options.aliases.is_some() {
            while self.try_expand_alias() {}
        }
    }

    /// Attach the non-resettable aggregate budget for this request.
    pub fn with_execution_budget(mut self, budget: crate::limits::ExecutionBudget) -> Self {
        self.execution_budget = Some(budget);
        self
    }

    /// Get the current token's span.
    pub fn current_span(&self) -> Span {
        self.current_span
    }

    /// Parse a string as a word (handling $var, $((expr)), ${...}, etc.).
    /// Used by the interpreter to expand operands in parameter expansions lazily.
    pub fn parse_word_string(input: &str) -> Word {
        let parser = Parser::new(input);
        parser.parse_word(input.to_string())
    }

    /// Parse a word string with caller-configured limits.
    ///
    /// This compatibility API cannot report deferred failures from nested
    /// parsing. Runtime callers must use `parse_word_string_checked`.
    pub fn parse_word_string_with_limits(input: &str, max_depth: usize, max_fuel: usize) -> Word {
        let parser = Parser::with_limits(input, max_depth, max_fuel);
        parser.parse_word(input.to_string())
    }

    pub(crate) fn parse_word_string_result(
        input: &str,
        max_depth: usize,
        max_fuel: usize,
    ) -> Result<Word> {
        let parser = Parser::with_limits(input, max_depth, max_fuel);
        let word = parser.parse_word(input.to_string());
        if let Some(error) = parser.deferred_error.take() {
            return Err(error);
        }
        Ok(word)
    }

    /// Runtime reparses must surface deferred nested-parser errors and share
    /// the request budget with their enclosing command.
    pub(crate) fn parse_word_string_checked(
        input: &str,
        max_depth: usize,
        max_fuel: usize,
        budget: crate::limits::ExecutionBudget,
    ) -> Result<Word> {
        let parser =
            Parser::with_limits(input, max_depth, max_fuel).with_execution_budget(budget.clone());
        let word = parser.parse_word(input.to_string());
        budget.check()?;
        if let Some(error) = parser.deferred_error.take() {
            return Err(error);
        }
        Ok(word)
    }

    /// Parse an associative array key kept as source text. Reading an element
    /// and `analyze` both use this, so they see the same substitutions.
    pub(crate) fn parse_assoc_key(input: &str, max_depth: usize, max_fuel: usize) -> Result<Word> {
        if input.contains(['"', '\'', '\\', '`']) {
            match Parser::with_limits(&format!(": {input}"), max_depth, max_fuel).parse() {
                Ok(script) => {
                    if let [Command::Simple(cmd)] = script.commands.as_slice()
                        && let [word] = cmd.args.as_slice()
                    {
                        return Ok(word.clone());
                    }
                }
                Err(e) if e.is_execution_abort() => return Err(e),
                Err(_) => {}
            }
        }
        Self::parse_word_string_result(input, max_depth, max_fuel)
    }

    pub(crate) fn parse_assoc_key_checked(
        input: &str,
        max_depth: usize,
        max_fuel: usize,
        budget: crate::limits::ExecutionBudget,
    ) -> Result<Word> {
        if input.contains(['"', '\'', '\\', '`']) {
            let source = format!(": {input}");
            let parsed = Parser::with_limits(&source, max_depth, max_fuel)
                .with_execution_budget(budget.clone())
                .parse();
            match parsed {
                Ok(script) => {
                    if let [Command::Simple(cmd)] = script.commands.as_slice()
                        && let [word] = cmd.args.as_slice()
                    {
                        return Ok(word.clone());
                    }
                }
                Err(e) if e.is_execution_abort() => return Err(e),
                Err(_) => {}
            }
        }
        Self::parse_word_string_checked(input, max_depth, max_fuel, budget)
    }

    /// Indirect reparses share request work/cancellation and enclosing depth.
    pub(crate) fn parse_indirect_word(
        input: &str,
        max_depth: usize,
        max_fuel: usize,
        current_depth: usize,
        budget: crate::limits::ExecutionBudget,
    ) -> Result<Word> {
        budget.consume_work(input.len() as u64)?;
        let mut parser =
            Parser::with_limits(input, max_depth, max_fuel).with_execution_budget(budget.clone());
        parser.current_depth = current_depth;
        let word = parser.parse_word(input.to_string());
        budget.check()?;
        if let Some(error) = parser.deferred_error.take() {
            return Err(error);
        }
        Ok(word)
    }

    /// Parse `input` as an unquoted here-document body: expansions apply,
    /// `"` is literal, and only `\$`, `` \` `` and `\\` are escapes. Used for
    /// prompt strings (`${x@P}`, PS1), which bash expands the same way.
    pub fn parse_heredoc_body_with_limits(input: &str, max_depth: usize, max_fuel: usize) -> Word {
        let parser = Parser::with_limits(input, max_depth, max_fuel);
        parser.parse_word(lexer::Lexer::heredoc_body_escapes(
            input,
            max_depth.min(HARD_MAX_AST_DEPTH),
        ))
    }

    /// Prompt reparses must charge the same request budget as their caller.
    pub(crate) fn parse_prompt_body(
        input: &str,
        max_depth: usize,
        max_fuel: usize,
        budget: crate::limits::ExecutionBudget,
    ) -> Result<Word> {
        let parser =
            Parser::with_limits(input, max_depth, max_fuel).with_execution_budget(budget.clone());
        let word = parser.parse_word(lexer::Lexer::heredoc_body_escapes(
            input,
            max_depth.min(HARD_MAX_AST_DEPTH),
        ));
        // Word parsing can turn child parse errors into literal text. A poisoned
        // request must still fail closed rather than continue with that fallback.
        budget.check()?;
        Ok(word)
    }

    /// Create a parse error with the current position. A grammar error
    /// (a construct that cannot continue with the current token) gets bash's
    /// wording instead of `message`; see [`Self::bash_grammar_error`].
    fn error(&self, message: impl Into<String>) -> Error {
        if let Some(err) = self.lexer_error() {
            return err;
        }
        let message = message.into();
        if let Some(err) = self.bash_grammar_error(&message) {
            return err;
        }
        Error::parse_at(
            message,
            self.current_span.start.line,
            self.current_span.start.column,
        )
    }

    /// bash reports a grammar error by the token it stopped at: `syntax error
    /// near unexpected token `T'` (a line end is `newline`), or, when input
    /// ran out inside an unfinished construct, `syntax error: unexpected end
    /// of file` on the line after the last one.
    fn bash_grammar_error(&self, message: &str) -> Option<Error> {
        // Constructs that may continue on later lines: running out of input
        // is an unexpected end of file.
        // (`f(` must close on its own line: bash stops at `newline`.)
        let unfinished = message.starts_with("syntax error: empty ")
            || (message.starts_with("expected '") && !message.ends_with("function definition"))
            || message.starts_with("expected command after");
        if !unfinished
            && !message.starts_with("unexpected token")
            && !message.starts_with("expected '")
        {
            return None;
        }
        let line = self.current_span.start.line;
        let near = |token: &str| {
            Some(Error::parse_at(
                // THREAT[TM-DOS-136]: a quoted token may span the whole input.
                crate::error::bounded_diagnostic(format_args!(
                    "syntax error near unexpected token `{token}'"
                )),
                line,
                self.current_span.start.column,
            ))
        };
        match &self.current_token {
            None if unfinished => Some(Error::parse_at(
                "syntax error: unexpected end of file",
                self.input.lines().count() + 1,
                1,
            )),
            None | Some(tokens::Token::Newline) => near("newline"),
            Some(_) => {
                let span = self.current_span;
                match self.input.get(span.start.offset..span.end.offset) {
                    Some(text) if !text.is_empty() => near(text),
                    _ => None,
                }
            }
        }
    }

    fn current_command_end_offset(&self) -> usize {
        if self.current_token.is_some() {
            self.current_span.start.offset
        } else {
            // Important decision: EOF keeps `current_span` on the last real token;
            // use that token end so skipped trailing comments are not retained in
            // persistent function source snapshots.
            self.current_span.end.offset
        }
    }

    /// Attach the current token's source text to a word built from it.
    fn with_raw(&self, mut word: Word) -> Word {
        if word.raw.is_none() {
            word.raw = self.current_raw.clone();
        }
        word
    }

    /// Start capturing word source text for a function body.
    fn enter_function_body(&mut self) {
        self.function_depth += 1;
        self.lexer.set_capture_raw(true);
    }

    fn leave_function_body(&mut self) {
        self.function_depth = self.function_depth.saturating_sub(1);
        if self.function_depth == 0 {
            self.lexer.set_capture_raw(false);
        }
    }

    fn source_slice(&self, start_offset: usize, end_offset: usize) -> Option<String> {
        self.input.get(start_offset..end_offset).map(str::to_owned)
    }

    pub(super) fn set_skip_backtick_defer(&mut self, skip: bool) {
        self.lexer.set_skip_backtick_defer(skip);
    }

    /// Consume one unit of fuel, returning an error if exhausted
    fn tick(&mut self) -> Result<()> {
        if let Some(budget) = &self.execution_budget {
            budget.consume_work(1)?;
        }
        if let Some(timeout) = self.timeout
            && self.started_at.elapsed() > timeout
        {
            return Err(Error::ResourceLimit(LimitExceeded::ParserTimeout(timeout)));
        }
        let remaining = self.fuel.get();
        if remaining == 0 {
            let used = self.max_fuel;
            return Err(Error::ResourceLimit(LimitExceeded::ParserExhausted(
                used,
                self.max_fuel,
            )));
        }
        self.fuel.set(remaining - 1);
        Ok(())
    }

    /// Consume multiple parser fuel units for lexer work that can scale with input size.
    /// THREAT[TM-DOS-064]: Heredoc rest-of-line re-injection copies command suffixes;
    /// charge each copied character so repeated heredocs cannot hide quadratic work
    /// outside parser fuel accounting.
    fn tick_units(&mut self, units: usize) -> Result<()> {
        if let Some(budget) = &self.execution_budget {
            budget.consume_work(u64::try_from(units).unwrap_or(u64::MAX))?;
        }
        if let Some(timeout) = self.timeout
            && self.started_at.elapsed() > timeout
        {
            return Err(Error::ResourceLimit(LimitExceeded::ParserTimeout(timeout)));
        }
        let remaining = self.fuel.get();
        if remaining < units {
            let used = self.max_fuel;
            return Err(Error::ResourceLimit(LimitExceeded::ParserExhausted(
                used,
                self.max_fuel,
            )));
        }
        self.fuel.set(remaining - units);
        Ok(())
    }

    /// Push nesting depth and check limit
    fn push_depth(&mut self) -> Result<()> {
        self.current_depth += 1;
        if self.current_depth > self.max_depth {
            return Err(Error::ResourceLimit(LimitExceeded::AstTooDeep(
                self.current_depth,
                self.max_depth,
            )));
        }
        Ok(())
    }

    /// Pop nesting depth
    fn pop_depth(&mut self) {
        if self.current_depth > 0 {
            self.current_depth -= 1;
        }
    }

    /// Check if current token is an error token and return the error if so
    fn check_error_token(&self) -> Result<()> {
        self.lexer_error().map_or(Ok(()), Err)
    }

    /// The error of an error token.
    fn lexer_error(&self) -> Option<Error> {
        let Some(tokens::Token::Error(msg)) = &self.current_token else {
            return None;
        };
        let close = match msg.as_str() {
            "unterminated double quote" => '"',
            "unterminated single quote" => '\'',
            "unterminated subscript" => ']',
            "unterminated command substitution" => return Some(self.unclosed_at_end(')')),
            lexer::UNCLOSED_ARITHMETIC | lexer::UNCLOSED_GROUP | UNCLOSED_ARRAY => ')',
            lexer::UNCLOSED_PARAMETER => '}',
            lexer::UNCLOSED_BACKTICK => '`',
            _ => {
                return Some(self.error_at_token(format!("syntax error: {msg}")));
            }
        };
        Some(self.error_at_token(format!(
            "unexpected EOF while looking for matching `{close}'"
        )))
    }

    fn error_at_token(&self, message: String) -> Error {
        let start = self.current_span.start;
        Error::parse_at(message, start.line, start.column)
    }

    /// bash reads a `$( )` or `<( )` with the parser itself, which notices the
    /// missing end on the line after the last one.
    fn unclosed_at_end(&self, close: char) -> Error {
        Error::parse_at(
            format!("unexpected EOF while looking for matching `{close}'"),
            self.lexer.position().line + usize::from(!self.input.ends_with('\n')),
            1,
        )
    }

    /// Parse the input and return the AST.
    pub fn parse(mut self) -> Result<Script> {
        self.parse_inner()
    }

    // Child parsers remain heap-owned throughout recursion; consuming a
    // boxed Parser through `parse(self)` would move it back onto the stack.
    fn parse_inner(&mut self) -> Result<Script> {
        let mut commands = Vec::new();
        let start_span = self.current_span;
        self.parse_script_into(&mut commands)?;
        let end_span = self.current_span;
        let (commands, command_end_lines) = commands.into_iter().unzip();
        let command_starts = std::mem::take(&mut self.top_starts);
        Ok(Script {
            commands,
            span: start_span.merge(end_span),
            trailing_error: None,
            command_end_lines,
            source: Some(Arc::from(self.input)),
            command_starts,
        })
    }

    /// Parse like bash reads a script: on a syntax error, also return the
    /// complete commands that ended on lines *before* the line where the
    /// failing command starts, so the caller can run them first (bash executes
    /// line by line and only then reports the error, exit 2). Commands sharing
    /// that line are dropped, as bash parses a whole line before running any
    /// of it.
    ///
    /// Errors deferred from a `$(...)` body carry no reliable position, so
    /// they keep whole-script semantics: no prefix is returned.
    pub fn parse_recovering(mut self) -> (Script, Option<Error>) {
        let mut commands = Vec::new();
        let start_span = self.current_span;
        let result = self.parse_script_into(&mut commands);
        let end_span = self.current_span;
        let (keep, err) = match result {
            Ok(()) => (commands.len(), None),
            Err(e) => {
                if self.deferred_error.take().is_some() {
                    self.error_was_deferred = true;
                }
                let keep = match &e {
                    Error::Parse { .. } if !self.error_was_deferred => {
                        let failed_line = self.failed_command_line;
                        commands
                            .iter()
                            .take_while(|(_, end)| *end < failed_line)
                            .count()
                    }
                    _ => 0,
                };
                (keep, Some(e))
            }
        };
        commands.truncate(keep);
        let (commands, command_end_lines) = commands.into_iter().unzip();
        let mut command_starts = std::mem::take(&mut self.top_starts);
        if err.is_some() {
            // Where the unparsed rest starts: the first dropped command, or
            // the one that failed.
            let rest = command_starts
                .get(keep)
                .copied()
                .unwrap_or(self.failed_command_start);
            command_starts.truncate(keep);
            command_starts.push(rest);
        }
        (
            Script {
                commands,
                span: start_span.merge(end_span),
                trailing_error: None,
                command_end_lines,
                source: Some(Arc::from(self.input)),
                command_starts,
            },
            err,
        )
    }

    /// Top-level command loop. Each command is stored with the last line read
    /// for it, see [`Script::command_end_lines`].
    fn parse_script_into(&mut self, commands: &mut Vec<(Command, usize)>) -> Result<()> {
        // Check if the very first token is an error
        self.check_error_token()?;

        while self.current_token.is_some() {
            self.tick()?;
            self.skip_newlines()?;
            if let Some(err) = self.lexer_error() {
                // The complete commands before this line still run.
                let start = self.current_span.start;
                self.failed_command_line = start.line;
                self.failed_command_start = (start.offset, start.line);
                return Err(err);
            }
            if self.current_token.is_none() {
                break;
            }
            let start_offset = self.current_span.start.offset;
            let start_line = self.current_span.start.line;
            self.failed_command_line = start_line;
            self.failed_command_start = (start_offset, start_line);
            self.top_level_list = true;
            let parsed = self.parse_command_list()?.map(|cmd| {
                self.top_starts.push((start_offset, start_line));
                commands.push((*cmd, self.last_line_read()));
            });
            if parsed.is_none()
                && self.current_token.is_some()
                && self.current_span.start.offset == start_offset
            {
                return Err(self.error("unexpected token"));
            }
        }

        // A `$(...)` body that failed to parse is a syntax error in the whole
        // script, exactly as in bash. Surfaced here because `parse_word` cannot
        // return `Result`.
        if let Some(err) = self.deferred_error.take() {
            self.error_was_deferred = true;
            return Err(err);
        }
        Ok(())
    }

    /// The last line read for the command that ends at the current token: its
    /// terminator's, or that of the here-document bodies after it.
    fn last_line_read(&self) -> usize {
        let line = self.current_span.start.line;
        if self.peeked_token.is_some()
            || !matches!(self.current_token, Some(tokens::Token::Newline))
        {
            return line;
        }
        let next = self.lexer.position();
        line.max(next.line - usize::from(next.column == 1))
    }

    fn advance(&mut self) {
        self.advance_token();
        // The word after a blank-ending alias value is checked too.
        while self.current_after_blank && self.try_expand_alias() {}
    }

    fn advance_token(&mut self) {
        let next = match self.peeked_token.take() {
            Some(peeked) => Some(peeked),
            None => self.lexer.next_spanned_token(),
        };
        if self.current_token.is_some() {
            self.prev_token_end = self.current_span.end.offset;
        }
        match next {
            Some(st) => {
                self.current_token = Some(st.token);
                self.current_span = st.span;
                self.current_raw = st.raw;
                self.current_plain = st.plain;
                self.current_after_blank = st.after_blank_alias;
            }
            None => {
                self.current_token = None;
                self.current_raw = None;
                self.current_plain = false;
                self.current_after_blank = false;
                // Keep the last span for error reporting
            }
        }
    }

    /// Peek at the next token without consuming the current one
    fn peek_next(&mut self) -> Option<&tokens::Token> {
        if self.peeked_token.is_none() {
            self.peeked_token = self.lexer.next_spanned_token();
        }
        self.peeked_token.as_ref().map(|st| &st.token)
    }

    fn skip_newlines(&mut self) -> Result<()> {
        while matches!(self.current_token, Some(tokens::Token::Newline)) {
            self.tick()?;
            self.advance();
        }
        Ok(())
    }

    // THREAT[TM-DOS-044]: Command enums are large. Heap-owned grammar results
    // avoid retaining their move temporaries on every recursive parser frame.
    // Unbox only when inserting into the public AST's command vectors.
    /// Parse a command list (commands connected by && or ||)
    fn parse_command_list(&mut self) -> Result<Option<Box<Command>>> {
        self.tick()?;
        let top_level = std::mem::take(&mut self.top_level_list);
        match self.current_token {
            Some(tokens::Token::Pipe) => return Err(self.error("unexpected token: |")),
            Some(tokens::Token::And) => return Err(self.error("unexpected token: &&")),
            Some(tokens::Token::Or) => return Err(self.error("unexpected token: ||")),
            _ => {}
        }
        let start_span = self.current_span;
        let first = self.parse_pipeline()?;
        if first.is_none() {
            return Ok(None);
        }

        let mut rest = Vec::new();

        loop {
            let op = match &self.current_token {
                Some(tokens::Token::And) => {
                    self.advance();
                    ListOperator::And
                }
                Some(tokens::Token::Or) => {
                    self.advance();
                    ListOperator::Or
                }
                Some(tokens::Token::Semicolon) => {
                    self.advance();
                    // bash's reader ends a top-level command at the end
                    // of its line: `{ls;` NL `}` runs `{ls` first.
                    if top_level && matches!(self.current_token, Some(tokens::Token::Newline)) {
                        break;
                    }
                    self.skip_newlines()?;
                    // Check if there's more to parse
                    if self.current_token.is_none()
                        || matches!(self.current_token, Some(tokens::Token::Newline))
                    {
                        break;
                    }
                    ListOperator::Semicolon
                }
                Some(tokens::Token::Background) => {
                    self.advance();
                    if top_level && matches!(self.current_token, Some(tokens::Token::Newline)) {
                        rest.push(empty_background(self.current_span));
                        break;
                    }
                    self.skip_newlines()?;
                    // Check if there's more to parse after &
                    if self.current_token.is_none()
                        || matches!(self.current_token, Some(tokens::Token::Newline))
                    {
                        // Just & at end - return as background
                        rest.push(empty_background(self.current_span));
                        break;
                    }
                    ListOperator::Background
                }
                _ => break,
            };

            self.skip_newlines()?;

            let parsed = self.parse_pipeline()?.map(|cmd| rest.push((op, *cmd)));
            if parsed.is_none() {
                // `{ cmd & }`, `do cmd & done`: the `&` before a closing
                // keyword still backgrounds `cmd`.
                if matches!(op, ListOperator::Background) {
                    rest.push(empty_background(self.current_span));
                }
                break;
            }
        }

        finish_command_list(first, rest, start_span.merge(self.current_span))
    }

    /// Parse a pipeline (commands connected by |)
    ///
    /// Handles `!` pipeline negation: `! cmd | cmd2` negates the exit code.
    fn parse_pipeline(&mut self) -> Result<Option<Box<Command>>> {
        let start_span = self.current_span;

        // Check for pipeline negation: `! command`
        let negated = match &self.current_token {
            Some(tokens::Token::Word(w)) if w == "!" => {
                self.advance();
                true
            }
            _ => false,
        };

        let first = self.parse_command()?;
        if first.is_none() {
            if negated {
                return Err(self.error("expected command after !"));
            }
            return Ok(None);
        }
        if !negated
            && !matches!(
                self.current_token,
                Some(tokens::Token::Pipe | tokens::Token::PipeBoth)
            )
        {
            return Ok(first);
        }
        let mut commands: Vec<Command> = first.into_iter().map(|cmd| *cmd).collect();

        while matches!(
            self.current_token,
            Some(tokens::Token::Pipe | tokens::Token::PipeBoth)
        ) {
            if matches!(self.current_token, Some(tokens::Token::PipeBoth))
                && let Some(prev) = commands.last_mut()
            {
                add_stderr_to_pipe(prev);
            }
            self.advance();
            self.skip_newlines()?;

            if self
                .parse_command()?
                .map(|cmd| commands.push(*cmd))
                .is_none()
            {
                return Err(self.error("expected command after |"));
            }
        }

        finish_pipeline(commands, negated, start_span.merge(self.current_span))
    }

    /// Parse redirections that follow a compound command (>, >>, 2>, etc.)
    fn parse_trailing_redirects(&mut self) -> Result<Vec<Redirect>> {
        let mut redirects = Vec::new();
        loop {
            match &self.current_token {
                Some(tokens::Token::RedirectOut) | Some(tokens::Token::Clobber) => {
                    let kind = if matches!(&self.current_token, Some(tokens::Token::Clobber)) {
                        RedirectKind::Clobber
                    } else {
                        RedirectKind::Output
                    };
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: None,
                            fd_var: None,
                            kind,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectAppend) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: None,
                            fd_var: None,
                            kind: RedirectKind::Append,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectIn) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: None,
                            fd_var: None,
                            kind: RedirectKind::Input,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectBoth) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: None,
                            fd_var: None,
                            kind: RedirectKind::OutputBoth,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectBothAppend) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        Self::push_append_both(&mut redirects, None, target);
                    }
                }
                Some(tokens::Token::DupOutput) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(1),
                            fd_var: None,
                            kind: RedirectKind::DupOutput,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectFd(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(fd),
                            fd_var: None,
                            kind: RedirectKind::Output,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::RedirectFdAppend(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(fd),
                            fd_var: None,
                            kind: RedirectKind::Append,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::DupFd(src_fd, dst_fd)) => {
                    let src_fd = *src_fd;
                    let dst_fd = *dst_fd;
                    self.advance();
                    redirects.push(Redirect {
                        fd: Some(src_fd),
                        fd_var: None,
                        kind: RedirectKind::DupOutput,
                        target: Word::literal(dst_fd.to_string()),
                        heredoc_delim: None,
                    });
                }
                Some(tokens::Token::DupFdCloseOut(fd)) => {
                    let fd = *fd;
                    self.advance();
                    redirects.push(Redirect {
                        fd: Some(fd),
                        fd_var: None,
                        kind: RedirectKind::DupOutput,
                        target: Word::literal("-"),
                        heredoc_delim: None,
                    });
                }
                Some(tokens::Token::DupFdWord(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(fd),
                            fd_var: None,
                            kind: RedirectKind::DupOutput,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::DupFdInWord(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(fd),
                            fd_var: None,
                            kind: RedirectKind::DupInput,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::DupInput) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(0),
                            fd_var: None,
                            kind: RedirectKind::DupInput,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::DupFdIn(src_fd, dst_fd)) => {
                    let src_fd = *src_fd;
                    let dst_fd = *dst_fd;
                    self.advance();
                    redirects.push(Redirect {
                        fd: Some(src_fd),
                        fd_var: None,
                        kind: RedirectKind::DupInput,
                        target: Word::literal(dst_fd.to_string()),
                        heredoc_delim: None,
                    });
                }
                Some(tokens::Token::DupFdClose(fd)) => {
                    let fd = *fd;
                    self.advance();
                    redirects.push(Redirect {
                        fd: Some(fd),
                        fd_var: None,
                        kind: RedirectKind::DupInput,
                        target: Word::literal("-"),
                        heredoc_delim: None,
                    });
                }
                Some(tokens::Token::RedirectFdIn(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: Some(fd),
                            fd_var: None,
                            kind: RedirectKind::Input,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::HereString) => {
                    self.advance();
                    if let Ok(target) = self.expect_word() {
                        redirects.push(Redirect {
                            fd: None,
                            fd_var: None,
                            kind: RedirectKind::HereString,
                            target,
                            heredoc_delim: None,
                        });
                    }
                }
                Some(tokens::Token::HereDoc)
                | Some(tokens::Token::HereDocStrip)
                | Some(tokens::Token::HereDocFd(..)) => {
                    // Rest-of-line tokens are re-injected by the lexer: more
                    // redirects may follow (`done <<A 3<<B`, `} <<A >out`).
                    self.parse_heredoc_redirect(&mut redirects, None)?;
                }
                Some(
                    tokens::Token::RedirectReadWrite
                    | tokens::Token::RedirectFdReadWrite(_)
                    | tokens::Token::HereStringFd(_),
                ) => {
                    self.parse_simple_redirect(&mut Vec::new(), &mut redirects)?;
                }
                // `} {fd}>file`: a `{name}` word followed by a redirect
                // operator names the fd variable.
                Some(tokens::Token::Word(w)) if Self::is_fd_var_word(w) => {
                    let mut words = vec![Word::literal(w.clone())];
                    if !matches!(
                        self.peek_next(),
                        Some(
                            tokens::Token::RedirectOut
                                | tokens::Token::Clobber
                                | tokens::Token::RedirectAppend
                                | tokens::Token::RedirectIn
                                | tokens::Token::HereString
                                | tokens::Token::DupOutput
                                | tokens::Token::DupInput
                                | tokens::Token::RedirectReadWrite
                                | tokens::Token::RedirectBothAppend
                                | tokens::Token::HereDoc
                                | tokens::Token::HereDocStrip
                        )
                    ) {
                        break;
                    }
                    self.advance();
                    match self.current_token {
                        Some(tokens::Token::HereDoc | tokens::Token::HereDocStrip) => {
                            let fd_var = self.pop_fd_var(&mut words);
                            self.parse_heredoc_redirect(&mut redirects, fd_var)?;
                        }
                        Some(tokens::Token::RedirectBothAppend) => {
                            self.parse_append_both(&mut words, &mut redirects)?;
                        }
                        _ => self.parse_simple_redirect(&mut words, &mut redirects)?,
                    }
                    if !words.is_empty() {
                        // `} {fd} >file`: a plain word cannot follow `}`.
                        return Err(
                            self.error("syntax error: unexpected word after compound command")
                        );
                    }
                }
                _ => break,
            }
        }
        Ok(redirects)
    }

    /// Parse a compound command and any trailing redirections
    fn parse_compound_with_redirects(
        &mut self,
        parser: impl FnOnce(&mut Self) -> Result<CompoundCommand>,
    ) -> Result<Option<Box<Command>>> {
        let compound = parser(self)?;
        let redirects = self.parse_trailing_redirects()?;
        Ok(Some(Box::new(Command::Compound(compound, redirects))))
    }

    /// The subscript of `name[sub]=...` as written in the source.
    fn raw_subscript(raw: &str, name: &str) -> Option<String> {
        let rest = raw.strip_prefix(name)?.strip_prefix('[')?;
        let mut depth = 1usize;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        let mut after = 0usize;
        for (i, c) in rest.char_indices() {
            if i < after {
                continue;
            }
            if !escaped && quote != Some('\'') && starts_command(&rest[i..]) {
                after = i + closed_command_len(&rest[i..])?;
                continue;
            }
            if escaped {
                escaped = false;
                continue;
            }
            match (quote, c) {
                (Some('\''), '\'') => quote = None,
                (Some('\''), _) => {}
                (_, '\\') => escaped = true,
                (Some('"'), '"') => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '[') => depth += 1,
                (None, ']') => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(rest[..i].to_string());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// `name=...`, `name+=...`, `name[sub]=...` with a valid name: an
    /// assignment, never a function name (`func-name=x () {...}` is one).
    fn is_assignment_like(word: &str) -> bool {
        let Some(eq) = word.find('=') else {
            return false;
        };
        let lhs = word[..eq].strip_suffix('+').unwrap_or(&word[..eq]);
        let name = lhs.split('[').next().unwrap_or(lhs);
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    /// Parse a single command (simple or compound)
    fn parse_command(&mut self) -> Result<Option<Box<Command>>> {
        self.skip_newlines()?;
        self.check_error_token()?;
        self.expand_command_alias();

        // Check for compound commands and function keyword
        if let Some(tokens::Token::Word(w)) = &self.current_token {
            let word = w.clone();
            match word.as_str() {
                "if" => return self.parse_compound_with_redirects(|s| s.parse_if()),
                "for" => return self.parse_compound_with_redirects(|s| s.parse_for()),
                "while" => return self.parse_compound_with_redirects(|s| s.parse_while()),
                "until" => return self.parse_compound_with_redirects(|s| s.parse_until()),
                "case" => return self.parse_compound_with_redirects(|s| s.parse_case()),
                "select" => return self.parse_compound_with_redirects(|s| s.parse_select()),
                "time" => return self.parse_compound_with_redirects(|s| s.parse_time()),
                "coproc" => return self.parse_compound_with_redirects(|s| s.parse_coproc()),
                "function" => return self.parse_function_keyword().map(|cmd| Some(Box::new(cmd))),
                _ => {
                    // Check for POSIX-style function: name() { body }
                    // Don't match if word contains '=' (that's an assignment like arr=(a b c))
                    // Reserved words (`then (cmd)`) never name a function.
                    if !Self::is_assignment_like(&word)
                        && !matches!(
                            word.as_str(),
                            "then" | "else" | "elif" | "fi" | "do" | "done" | "esac" | "in" | "!"
                        )
                        && matches!(self.peek_next(), Some(tokens::Token::LeftParen))
                    {
                        return self.parse_function_posix().map(|cmd| Some(Box::new(cmd)));
                    }
                }
            }
        }

        // Check for conditional expression [[ ... ]]
        if matches!(self.current_token, Some(tokens::Token::DoubleLeftBracket)) {
            return self.parse_compound_with_redirects(|s| s.parse_conditional());
        }

        // Check for arithmetic command ((expression))
        if matches!(self.current_token, Some(tokens::Token::DoubleLeftParen)) {
            return self.parse_compound_with_redirects(|s| s.parse_arithmetic_command());
        }

        // Check for subshell
        if matches!(self.current_token, Some(tokens::Token::LeftParen)) {
            return self.parse_compound_with_redirects(|s| s.parse_subshell());
        }

        // Check for brace group
        if matches!(self.current_token, Some(tokens::Token::LeftBrace)) {
            return self.parse_compound_with_redirects(|s| s.parse_brace_group());
        }

        // Default to simple command
        self.parse_simple_command()
            .map(|cmd| cmd.map(|cmd| Box::new(Command::Simple(cmd))))
    }

    /// Parse an if statement
    fn parse_if(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'if'
        self.skip_newlines()?;

        // Parse condition
        let condition = self.parse_compound_list("then")?;
        if condition.is_empty() {
            // bash: `if then` stops at `then`.
            self.pop_depth();
            return Err(self.error("syntax error: empty if condition"));
        }

        // Expect 'then'
        self.expect_keyword("then")?;
        self.skip_newlines()?;

        // Parse then branch
        let then_branch = self.parse_compound_list_until(&["elif", "else", "fi"])?;

        // Bash requires at least one command in then branch
        if then_branch.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty then clause"));
        }

        // Parse elif branches
        let mut elif_branches = Vec::new();
        while self.is_keyword("elif") {
            self.advance(); // consume 'elif'
            self.skip_newlines()?;

            let elif_condition = self.parse_compound_list("then")?;
            if elif_condition.is_empty() {
                self.pop_depth();
                return Err(self.error("syntax error: empty elif condition"));
            }
            self.expect_keyword("then")?;
            self.skip_newlines()?;

            let elif_body = self.parse_compound_list_until(&["elif", "else", "fi"])?;

            // Bash requires at least one command in elif branch
            if elif_body.is_empty() {
                self.pop_depth();
                return Err(self.error("syntax error: empty elif clause"));
            }

            elif_branches.push((elif_condition, elif_body));
        }

        // Parse else branch
        let else_branch = if self.is_keyword("else") {
            self.advance(); // consume 'else'
            self.skip_newlines()?;
            let branch = self.parse_compound_list("fi")?;

            // Bash requires at least one command in else branch
            if branch.is_empty() {
                self.pop_depth();
                return Err(self.error("syntax error: empty else clause"));
            }

            Some(branch)
        } else {
            None
        };

        // Expect 'fi'
        self.expect_keyword("fi")?;

        self.pop_depth();
        Ok(CompoundCommand::If(IfCommand {
            condition,
            then_branch,
            elif_branches,
            else_branch,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse a for loop
    fn parse_for(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'for'
        self.skip_newlines()?;

        // Check for C-style for loop: for ((init; cond; step))
        if matches!(self.current_token, Some(tokens::Token::DoubleLeftParen)) {
            let result = self.parse_arithmetic_for_inner(start_span);
            self.pop_depth();
            return result;
        }

        // Expect variable name
        let variable = match &self.current_token {
            Some(tokens::Token::Word(w))
            | Some(tokens::Token::LiteralWord(w))
            | Some(tokens::Token::QuotedWord(w))
            | Some(tokens::Token::QuotedGlobWord(w)) => w.clone(),
            _ => {
                self.pop_depth();
                return Err(Error::parse(
                    "expected variable name in for loop".to_string(),
                ));
            }
        };
        self.advance();
        // `for i` NL `in a b`: newlines may come before `in` (not a `;`).
        self.skip_newlines()?;

        // Check for 'in' keyword
        let words = if self.is_keyword("in") {
            self.advance(); // consume 'in'

            // Parse word list until a list terminator (newline/;)
            let mut words = Vec::new();
            loop {
                match &self.current_token {
                    // `do`/`done` are reserved words only in command position.
                    // Inside the `in` list they are ordinary words until a list
                    // terminator (`;`/newline), matching bash: `for a in do; do
                    // echo $a; done` iterates over the single word `do`.
                    Some(tokens::Token::Word(w))
                    | Some(tokens::Token::QuotedWord(w))
                    | Some(tokens::Token::QuotedGlobWord(w)) => {
                        let is_quoted = matches!(
                            &self.current_token,
                            Some(tokens::Token::QuotedWord(_))
                                | Some(tokens::Token::QuotedGlobWord(_))
                        );
                        let mut word = self.parse_word(w.clone());
                        if is_quoted {
                            word.quoted = true;
                        }
                        if matches!(&self.current_token, Some(tokens::Token::QuotedGlobWord(_))) {
                            word.has_unquoted_glob = true;
                        }
                        words.push(self.with_raw(word));
                        self.advance();
                    }
                    Some(tokens::Token::LiteralWord(w)) => {
                        words.push(Word {
                            parts: vec![WordPart::Literal(w.clone())],
                            quoted: true,
                            has_unquoted_glob: false,
                            part_quoted: Vec::new(),
                            raw: self.current_raw.clone(),
                        });
                        self.advance();
                    }
                    Some(tokens::Token::Newline) | Some(tokens::Token::Semicolon) => {
                        self.advance();
                        break;
                    }
                    _ => break,
                }
            }
            Some(words)
        } else {
            // for var; do ... (iterates over positional params)
            // Consume optional semicolon before 'do'
            if matches!(self.current_token, Some(tokens::Token::Semicolon)) {
                self.advance();
            }
            None
        };

        self.skip_newlines()?;

        let body = match self.parse_for_body() {
            Ok(body) => body,
            Err(e) => {
                self.pop_depth();
                return Err(e);
            }
        };

        self.pop_depth();
        Ok(CompoundCommand::For(ForCommand {
            variable,
            words,
            body,
            span: start_span.merge(self.current_span),
        }))
    }

    /// A `for` body: `do list; done`, or bash's `{ list; }` form
    /// (`for ((i=0; i<3; i++)) { echo $i; }`).
    fn parse_for_body(&mut self) -> Result<Vec<Command>> {
        if matches!(self.current_token, Some(tokens::Token::LeftBrace)) {
            let group = self.parse_brace_group()?;
            return Ok(vec![Command::Compound(group, Vec::new())]);
        }
        self.expect_keyword("do")?;
        self.skip_newlines()?;
        let body = self.parse_compound_list("done")?;
        // Bash requires at least one command in loop body
        if body.is_empty() {
            return Err(self.error("syntax error: empty for loop body"));
        }
        self.expect_keyword("done")?;
        Ok(body)
    }

    /// Parse select loop: select var in list; do body; done
    fn parse_select(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'select'
        self.skip_newlines()?;

        // Expect variable name
        let variable = match &self.current_token {
            Some(tokens::Token::Word(w))
            | Some(tokens::Token::LiteralWord(w))
            | Some(tokens::Token::QuotedWord(w))
            | Some(tokens::Token::QuotedGlobWord(w)) => w.clone(),
            _ => {
                self.pop_depth();
                return Err(Error::parse("expected variable name in select".to_string()));
            }
        };
        self.advance();

        // Expect 'in' keyword
        if !self.is_keyword("in") {
            self.pop_depth();
            return Err(Error::parse("expected 'in' in select".to_string()));
        }
        self.advance(); // consume 'in'

        // Parse word list until a list terminator (newline/;)
        let mut words = Vec::new();
        loop {
            match &self.current_token {
                // `do`/`done` are reserved words only in command position.
                // Inside the `in` list they are ordinary words until a list
                // terminator (`;`/newline), matching bash.
                Some(tokens::Token::Word(w))
                | Some(tokens::Token::QuotedWord(w))
                | Some(tokens::Token::QuotedGlobWord(w)) => {
                    let is_quoted = matches!(
                        &self.current_token,
                        Some(tokens::Token::QuotedWord(_)) | Some(tokens::Token::QuotedGlobWord(_))
                    );
                    let mut word = self.parse_word(w.clone());
                    if is_quoted {
                        word.quoted = true;
                    }
                    if matches!(&self.current_token, Some(tokens::Token::QuotedGlobWord(_))) {
                        word.has_unquoted_glob = true;
                    }
                    words.push(self.with_raw(word));
                    self.advance();
                }
                Some(tokens::Token::LiteralWord(w)) => {
                    words.push(Word {
                        parts: vec![WordPart::Literal(w.clone())],
                        quoted: true,
                        has_unquoted_glob: false,
                        part_quoted: Vec::new(),
                        raw: self.current_raw.clone(),
                    });
                    self.advance();
                }
                Some(tokens::Token::Newline) | Some(tokens::Token::Semicolon) => {
                    self.advance();
                    break;
                }
                _ => break,
            }
        }

        self.skip_newlines()?;

        // Expect 'do'
        self.expect_keyword("do")?;
        self.skip_newlines()?;

        // Parse body
        let body = self.parse_compound_list("done")?;

        // Bash requires at least one command in loop body
        if body.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty select loop body"));
        }

        // Expect 'done'
        self.expect_keyword("done")?;

        self.pop_depth();
        Ok(CompoundCommand::Select(SelectCommand {
            variable,
            words,
            body,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse C-style arithmetic for loop inner: for ((init; cond; step)); do body; done
    /// Note: depth tracking is done by parse_for which calls this
    fn parse_arithmetic_for_inner(&mut self, start_span: Span) -> Result<CompoundCommand> {
        // Read the three expressions separated by semicolons
        let mut parts: Vec<String> = Vec::new();
        let mut raw_parts: Option<Vec<String>> = None;
        let mut current_expr = String::new();
        let mut paren_depth = 0;

        if self.peeked_token.is_none() {
            // Read `((init; cond; step))` as written (see read_dparen_body).
            let Some(body) = self.lexer.read_dparen_body() else {
                return Err(Error::parse(
                    "unexpected end of input in for loop".to_string(),
                ));
            };
            let raws = split_arith_for_parts(&body);
            if raws.len() != 3 {
                return Err(self.error("syntax error: arithmetic expression required"));
            }
            parts = raws.iter().map(|p| arith_exec_text(p)).collect();
            raw_parts = Some(raws);
            self.advance();
        } else {
            self.advance(); // consume '(('
        }

        while raw_parts.is_none() {
            match &self.current_token {
                Some(tokens::Token::DoubleRightParen) => {
                    // End of the (( )) section
                    parts.push(current_expr.trim().to_string());
                    self.advance();
                    break;
                }
                Some(tokens::Token::LeftParen) => {
                    paren_depth += 1;
                    current_expr.push('(');
                    self.advance();
                }
                Some(tokens::Token::RightParen) => {
                    if paren_depth > 0 {
                        paren_depth -= 1;
                        current_expr.push(')');
                        self.advance();
                    } else {
                        // Unexpected - probably error
                        self.advance();
                    }
                }
                Some(tokens::Token::Semicolon) => {
                    if paren_depth == 0 {
                        // Separator between init, cond, step
                        parts.push(current_expr.trim().to_string());
                        current_expr.clear();
                    } else {
                        current_expr.push(';');
                    }
                    self.advance();
                }
                Some(tokens::Token::Word(w))
                | Some(tokens::Token::LiteralWord(w))
                | Some(tokens::Token::QuotedWord(w))
                | Some(tokens::Token::QuotedGlobWord(w)) => {
                    // Don't add space when joining operator pairs like < + =3 → <=3
                    let skip_space = current_expr.ends_with('<')
                        || current_expr.ends_with('>')
                        || current_expr.ends_with(' ')
                        || current_expr.ends_with('(')
                        || current_expr.is_empty();
                    if !skip_space {
                        current_expr.push(' ');
                    }
                    current_expr.push_str(w);
                    self.advance();
                }
                Some(tokens::Token::Newline) => {
                    self.advance();
                }
                // Handle operators that are normally special tokens but valid in arithmetic
                Some(tokens::Token::RedirectIn) => {
                    current_expr.push('<');
                    self.advance();
                }
                Some(tokens::Token::RedirectOut) => {
                    current_expr.push('>');
                    self.advance();
                }
                Some(tokens::Token::And) => {
                    current_expr.push_str("&&");
                    self.advance();
                }
                Some(tokens::Token::Or) => {
                    current_expr.push_str("||");
                    self.advance();
                }
                Some(tokens::Token::Pipe) => {
                    current_expr.push('|');
                    self.advance();
                }
                Some(tokens::Token::Background) => {
                    current_expr.push('&');
                    self.advance();
                }
                None => {
                    return Err(Error::parse(
                        "unexpected end of input in for loop".to_string(),
                    ));
                }
                _ => {
                    self.advance();
                }
            }
        }

        // Ensure we have exactly 3 parts
        while parts.len() < 3 {
            parts.push(String::new());
        }

        let init = parts.first().cloned().unwrap_or_default();
        let condition = parts.get(1).cloned().unwrap_or_default();
        let step = parts.get(2).cloned().unwrap_or_default();

        self.skip_newlines()?;

        // Skip optional semicolon after ))
        if matches!(self.current_token, Some(tokens::Token::Semicolon)) {
            self.advance();
        }
        self.skip_newlines()?;

        let body = self.parse_for_body()?;

        Ok(CompoundCommand::ArithmeticFor(ArithmeticForCommand {
            init,
            condition,
            step,
            raw: raw_parts,
            body,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse a while loop
    fn parse_while(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'while'
        self.skip_newlines()?;

        // Parse condition
        let condition = self.parse_compound_list("do")?;
        if condition.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty while condition"));
        }

        // Expect 'do'
        self.expect_keyword("do")?;
        self.skip_newlines()?;

        // Parse body
        let body = self.parse_compound_list("done")?;

        // Bash requires at least one command in loop body
        if body.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty while loop body"));
        }

        // Expect 'done'
        self.expect_keyword("done")?;

        self.pop_depth();
        Ok(CompoundCommand::While(WhileCommand {
            condition,
            body,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse an until loop
    fn parse_until(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'until'
        self.skip_newlines()?;

        // Parse condition
        let condition = self.parse_compound_list("do")?;
        if condition.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty until condition"));
        }

        // Expect 'do'
        self.expect_keyword("do")?;
        self.skip_newlines()?;

        // Parse body
        let body = self.parse_compound_list("done")?;

        // Bash requires at least one command in loop body
        if body.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty until loop body"));
        }

        // Expect 'done'
        self.expect_keyword("done")?;

        self.pop_depth();
        Ok(CompoundCommand::Until(UntilCommand {
            condition,
            body,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse a case statement: case WORD in pattern) commands ;; ... esac
    fn parse_case(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.push_depth()?;
        self.advance(); // consume 'case'
        self.skip_newlines()?;

        // Get the word to match against
        let word = self.expect_word()?;
        self.skip_newlines()?;

        // Expect 'in'
        self.expect_keyword("in")?;
        self.skip_newlines()?;

        // Parse case items
        let mut cases = Vec::new();
        while !self.is_keyword("esac") && self.current_token.is_some() {
            self.skip_newlines()?;
            if self.is_keyword("esac") {
                break;
            }

            // Parse patterns (pattern1 | pattern2 | ...)
            // Optional leading (
            if matches!(self.current_token, Some(tokens::Token::LeftParen)) {
                self.advance();
            }

            let mut patterns = Vec::new();
            while matches!(
                &self.current_token,
                Some(tokens::Token::Word(_))
                    | Some(tokens::Token::LiteralWord(_))
                    | Some(tokens::Token::QuotedWord(_))
                    | Some(tokens::Token::QuotedGlobWord(_))
            ) {
                let pattern = match &self.current_token {
                    Some(tokens::Token::LiteralWord(w)) => Word {
                        // LiteralWord already decoded lexer-only sentinels and must not
                        // be reparsed; otherwise escaped dollars can become expansions.
                        parts: vec![WordPart::Literal(w.clone())],
                        quoted: true,
                        has_unquoted_glob: false,
                        part_quoted: Vec::new(),
                        raw: self.current_raw.clone(),
                    },
                    Some(tokens::Token::Word(w))
                    | Some(tokens::Token::QuotedWord(w))
                    | Some(tokens::Token::QuotedGlobWord(w)) => {
                        // Keep the quoting flags: quoted pattern text matches
                        // literally (`"$x")`, `a\*)`).
                        let mut word = self.parse_word(w.clone());
                        match &self.current_token {
                            Some(tokens::Token::QuotedWord(_)) => word.quoted = true,
                            Some(tokens::Token::QuotedGlobWord(_)) => {
                                word.quoted = true;
                                word.has_unquoted_glob = true;
                            }
                            _ => {}
                        }
                        word
                    }
                    _ => unreachable!(),
                };
                patterns.push(self.with_raw(pattern));
                self.advance();

                // Check for | between patterns
                if matches!(self.current_token, Some(tokens::Token::Pipe)) {
                    self.advance();
                } else {
                    break;
                }
            }

            // Expect )
            if !matches!(self.current_token, Some(tokens::Token::RightParen)) {
                self.pop_depth();
                return Err(self.error("expected ')' after case pattern"));
            }
            self.advance();
            self.skip_newlines()?;

            // Parse commands until ;; or esac
            let mut commands = Vec::new();
            while !self.is_case_terminator()
                && !self.is_keyword("esac")
                && self.current_token.is_some()
            {
                if let Some(cmd) = self.parse_command_list()? {
                    commands.push(*cmd);
                }
                self.skip_newlines()?;
            }

            let terminator = self.parse_case_terminator();
            cases.push(CaseItem {
                patterns,
                commands,
                terminator,
            });
            self.skip_newlines()?;
        }

        // Expect 'esac'
        self.expect_keyword("esac")?;

        self.pop_depth();
        Ok(CompoundCommand::Case(CaseCommand {
            word,
            cases,
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse the reserved-word pipeline form, plus the useful GNU report flags.
    fn parse_time(&mut self) -> Result<CompoundCommand> {
        let start_span = self.current_span;
        self.advance(); // consume 'time'
        self.skip_newlines()?;

        let mut posix_format = false;
        let mut format = None;
        let mut output = None;
        let mut append = false;
        let mut verbose = false;
        let mut option_error = None;

        while let Some(option) = self.current_word_str() {
            if option == "--" {
                self.advance();
                self.skip_newlines()?;
                break;
            }
            if !option.starts_with('-') || option == "-" {
                break;
            }

            self.advance();
            match option.as_str() {
                "-p" => posix_format = true,
                "-a" | "--append" => append = true,
                "-v" | "--verbose" => verbose = true,
                "-f" | "--format" => {
                    format = self.current_word_to_word();
                    if format.is_some() {
                        self.advance();
                    } else {
                        option_error = Some(format!("option '{option}' requires an argument"));
                    }
                }
                "-o" | "--output" => {
                    output = self.current_word_to_word();
                    if output.is_some() {
                        self.advance();
                    } else {
                        option_error = Some(format!("option '{option}' requires an argument"));
                    }
                }
                _ if option.starts_with("--format=") => {
                    format = Some(Word::literal(option[9..].to_string()));
                }
                _ if option.starts_with("--output=") => {
                    output = Some(Word::literal(option[9..].to_string()));
                }
                _ if option.starts_with("-f") && option.len() > 2 => {
                    format = Some(Word::literal(option[2..].to_string()));
                }
                _ if option.starts_with("-o") && option.len() > 2 => {
                    output = Some(Word::literal(option[2..].to_string()));
                }
                _ => option_error = Some(format!("unrecognized option '{option}'")),
            }
            self.skip_newlines()?;
            if option_error.is_some() {
                break;
            }
        }

        self.push_depth()?; // `time time time ...`
        let command = self.parse_pipeline()?;
        self.pop_depth();

        Ok(CompoundCommand::Time(Box::new(TimeCommand {
            posix_format,
            format,
            output,
            append,
            verbose,
            option_error,
            command,
            span: start_span.merge(self.current_span),
        })))
    }

    /// Parse a coproc command: `coproc [NAME] command`
    ///
    /// If the token after `coproc` is a simple word followed by a compound
    /// command (`{`, `(`, `while`, `for`, etc.), it is treated as the coproc
    /// name. Otherwise the command starts immediately and the default name
    /// "COPROC" is used.
    fn parse_coproc(&mut self) -> Result<CompoundCommand> {
        self.tick()?;
        self.push_depth()?;

        let result = (|| {
            let start_span = self.current_span;
            self.advance(); // consume 'coproc'
            self.skip_newlines()?;

            // Determine if next token is a NAME (simple word that is NOT a compound-
            // command keyword and is followed by a compound command start).
            let (name, consumed_name) = if let Some(tokens::Token::Word(w)) = &self.current_token {
                let word = w.clone();
                let is_compound_keyword = matches!(
                    word.as_str(),
                    "if" | "for" | "while" | "until" | "case" | "select" | "time" | "coproc"
                );
                let next_is_compound_start = matches!(
                    self.peek_next(),
                    Some(tokens::Token::LeftBrace) | Some(tokens::Token::LeftParen)
                );
                if !is_compound_keyword && next_is_compound_start {
                    self.advance(); // consume the NAME
                    self.skip_newlines()?;
                    (word, true)
                } else {
                    ("COPROC".to_string(), false)
                }
            } else {
                ("COPROC".to_string(), false)
            };

            let _ = consumed_name;

            // Parse the command body (could be simple, compound, or pipeline)
            let body = self.parse_pipeline()?;
            let body = body.ok_or_else(|| self.error("coproc: missing command"))?;

            Ok(CompoundCommand::Coproc(ast::CoprocCommand {
                name,
                body,
                span: start_span.merge(self.current_span),
            }))
        })();

        self.pop_depth();
        result
    }

    /// Check if current token is ;; (case terminator)
    fn is_case_terminator(&self) -> bool {
        matches!(
            self.current_token,
            Some(tokens::Token::DoubleSemicolon)
                | Some(tokens::Token::SemiAmp)
                | Some(tokens::Token::DoubleSemiAmp)
        )
    }

    /// Parse case terminator: `;;` (break), `;&` (fallthrough), `;;&` (continue matching)
    fn parse_case_terminator(&mut self) -> ast::CaseTerminator {
        match self.current_token {
            Some(tokens::Token::SemiAmp) => {
                self.advance();
                ast::CaseTerminator::FallThrough
            }
            Some(tokens::Token::DoubleSemiAmp) => {
                self.advance();
                ast::CaseTerminator::Continue
            }
            Some(tokens::Token::DoubleSemicolon) => {
                self.advance();
                ast::CaseTerminator::Break
            }
            _ => ast::CaseTerminator::Break,
        }
    }

    /// Parse a subshell (commands in parentheses)
    fn parse_subshell(&mut self) -> Result<CompoundCommand> {
        self.push_depth()?;
        self.advance(); // consume '('
        self.skip_newlines()?;

        let mut commands = Vec::new();
        while !matches!(
            self.current_token,
            Some(tokens::Token::RightParen) | Some(tokens::Token::DoubleRightParen) | None
        ) {
            self.skip_newlines()?;
            if matches!(
                self.current_token,
                Some(tokens::Token::RightParen) | Some(tokens::Token::DoubleRightParen)
            ) {
                break;
            }
            if let Some(cmd) = self.parse_command_list()? {
                commands.push(*cmd);
            }
        }

        if matches!(self.current_token, Some(tokens::Token::DoubleRightParen)) {
            // `))` at end of nested subshells: consume as single `)`, leave `)` for parent
            self.current_token = Some(tokens::Token::RightParen);
        } else if !matches!(self.current_token, Some(tokens::Token::RightParen)) {
            self.pop_depth();
            return Err(self.error("expected ')' to close subshell"));
        } else {
            self.advance(); // consume ')'
        }

        self.pop_depth();
        Ok(CompoundCommand::Subshell(commands))
    }

    /// Parse a brace group
    fn parse_brace_group(&mut self) -> Result<CompoundCommand> {
        self.push_depth()?;
        self.advance(); // consume '{'
        self.skip_newlines()?;

        let mut commands = Vec::new();
        while !matches!(self.current_token, Some(tokens::Token::RightBrace) | None) {
            self.skip_newlines()?;
            if matches!(self.current_token, Some(tokens::Token::RightBrace)) {
                break;
            }
            if let Some(cmd) = self.parse_command_list()? {
                commands.push(*cmd);
            }
        }

        if !matches!(self.current_token, Some(tokens::Token::RightBrace)) {
            self.pop_depth();
            return Err(self.error("expected '}' to close brace group"));
        }

        // Bash requires at least one command in a brace group
        if commands.is_empty() {
            self.pop_depth();
            return Err(self.error("syntax error: empty brace group"));
        }

        self.advance(); // consume '}'

        self.pop_depth();
        Ok(CompoundCommand::BraceGroup(commands))
    }

    /// Parse arithmetic command ((expression))
    /// Parse [[ conditional expression ]]
    fn parse_conditional(&mut self) -> Result<CompoundCommand> {
        // The source of `c[$k]` tells its quotes from those of the value.
        let was_capturing = self.lexer.capture_raw();
        self.lexer.set_capture_raw(true);
        let parsed = self.parse_conditional_words();
        self.lexer.set_capture_raw(was_capturing);
        parsed
    }

    fn parse_conditional_words(&mut self) -> Result<CompoundCommand> {
        self.advance(); // consume '[['

        let mut words = Vec::new();
        // Token shapes for the grammar check below, one per word.
        let mut kinds: Vec<CondTok> = Vec::new();
        let mut saw_regex_op = false;

        loop {
            match &self.current_token {
                Some(tokens::Token::DoubleRightBracket) => {
                    self.advance(); // consume ']]'
                    break;
                }
                Some(tokens::Token::Word(w))
                | Some(tokens::Token::LiteralWord(w))
                | Some(tokens::Token::QuotedWord(w))
                | Some(tokens::Token::QuotedGlobWord(w)) => {
                    let w_clone = w.clone();
                    let is_quoted = matches!(
                        self.current_token,
                        Some(tokens::Token::QuotedWord(_)) | Some(tokens::Token::QuotedGlobWord(_))
                    );
                    let is_literal =
                        matches!(self.current_token, Some(tokens::Token::LiteralWord(_)));
                    // Only a bare unquoted word can be an operator (`'!'` and
                    // `$op` are operands).
                    let op_text = (matches!(self.current_token, Some(tokens::Token::Word(_)))
                        && !w_clone.contains(['$', '`', '\\', '\x00', '\u{1e}', '\u{1f}']))
                    .then(|| w_clone.clone());

                    // After =~, handle regex pattern.
                    // If the pattern contains $ (variable reference), parse it as a
                    // normal word so variables expand. Keep quoted/literal tokens as
                    // literal regex patterns to preserve shell quoting semantics.
                    if saw_regex_op {
                        if w_clone.contains('$') && !is_quoted && !is_literal {
                            // Variable reference — parse normally for expansion
                            let parsed = self.parse_word(w_clone);
                            words.push(self.with_raw(parsed));
                            self.advance();
                        } else {
                            let pattern = self.collect_conditional_regex_pattern(&w_clone);
                            words.push(Word::literal(&pattern));
                        }
                        kinds.push(CondTok::Word(None));
                        saw_regex_op = false;
                        continue;
                    }

                    if w_clone == "=~" && !is_quoted && !is_literal && self.peeked_token.is_none() {
                        // Read the operand from source: bash lexes it as one
                        // regex word, where `#`, `|` and spaces in groups are
                        // pattern text, not comments or operators.
                        words.push(Word::literal("=~"));
                        kinds.push(CondTok::Word(Some("=~".to_string())));
                        let regex = match self.lexer.read_cond_regex_parts() {
                            Ok(regex) => regex,
                            Err(msg) => {
                                self.current_token = Some(tokens::Token::Error(msg));
                                return Err(self
                                    .lexer_error()
                                    .unwrap_or_else(|| self.error("syntax error")));
                            }
                        };
                        if regex.unclosed {
                            // bash reads the group to end of input, then the
                            // conditional grammar rejects the missing operand
                            // there: two diagnostics, the second on the line
                            // after the last.
                            let eof_line = self.input.lines().count() + 1;
                            return Err(Error::parse_at(
                                format!(
                                    "unexpected EOF while looking for matching `)'\n\
                                     line {eof_line}: unexpected argument to conditional binary operator"
                                ),
                                self.current_span.start.line,
                                self.current_span.start.column,
                            ));
                        }
                        if !regex.raw.is_empty() {
                            let mut word = self.cond_regex_word(regex.pieces);
                            word.raw = Some(regex.raw);
                            words.push(word);
                            kinds.push(CondTok::Word(None));
                        }
                        self.advance();
                        continue;
                    }
                    if w_clone == "=~" {
                        saw_regex_op = true;
                    }

                    let word = if is_literal {
                        Word {
                            parts: vec![WordPart::Literal(w_clone)],
                            quoted: true,
                            has_unquoted_glob: false,
                            part_quoted: Vec::new(),
                            raw: self.current_raw.clone(),
                        }
                    } else {
                        let mut parsed = self.parse_word(w_clone);
                        if is_quoted {
                            parsed.quoted = true;
                        }
                        if matches!(self.current_token, Some(tokens::Token::QuotedGlobWord(_))) {
                            parsed.has_unquoted_glob = true;
                        }
                        parsed
                    };
                    words.push(self.with_raw(word));
                    // bash reads the pattern after `==`/`!=`/`=` with extglob
                    // on: `[[ x == --!(a|b) ]]` needs no `shopt -s extglob`.
                    let pattern_next = matches!(op_text.as_deref(), Some("==" | "!=" | "="));
                    kinds.push(CondTok::Word(op_text));
                    if pattern_next {
                        let saved = self.lexer.extglob_bang();
                        self.lexer.set_extglob_bang(true);
                        self.advance();
                        self.lexer.set_extglob_bang(saved);
                    } else {
                        self.advance();
                    }
                }
                // Operators that the lexer tokenizes separately
                Some(tokens::Token::And) => {
                    words.push(Word::literal("&&"));
                    kinds.push(CondTok::Op("&&"));
                    self.advance();
                }
                Some(tokens::Token::Or) => {
                    words.push(Word::literal("||"));
                    kinds.push(CondTok::Op("||"));
                    self.advance();
                }
                Some(tokens::Token::LeftParen) => {
                    if saw_regex_op {
                        // Regex pattern starts with '(' — collect it
                        let pattern = self.collect_conditional_regex_pattern("(");
                        words.push(Word::literal(&pattern));
                        kinds.push(CondTok::Word(None));
                        saw_regex_op = false;
                        continue;
                    }
                    words.push(Word::literal("("));
                    kinds.push(CondTok::Op("("));
                    self.advance();
                }
                Some(tokens::Token::RightParen) => {
                    words.push(Word::literal(")"));
                    kinds.push(CondTok::Op(")"));
                    self.advance();
                }
                Some(tokens::Token::DoubleLeftParen) if !saw_regex_op => {
                    for _ in 0..2 {
                        words.push(Word::literal("("));
                        kinds.push(CondTok::Op("("));
                    }
                    self.advance();
                }
                Some(tokens::Token::DoubleRightParen) => {
                    for _ in 0..2 {
                        words.push(Word::literal(")"));
                        kinds.push(CondTok::Op(")"));
                    }
                    self.advance();
                }
                // Inside `[[ ]]` these are string comparison operators, not
                // redirections (bash's conditional grammar has no redirects).
                Some(tokens::Token::RedirectIn) => {
                    words.push(Word::literal("<"));
                    kinds.push(CondTok::Op("<"));
                    self.advance();
                }
                Some(tokens::Token::RedirectOut) => {
                    words.push(Word::literal(">"));
                    kinds.push(CondTok::Op(">"));
                    self.advance();
                }
                // `[[ { =~ "{" ]]`: braces are plain words here.
                Some(tokens::Token::LeftBrace) | Some(tokens::Token::RightBrace) => {
                    let text = if matches!(self.current_token, Some(tokens::Token::LeftBrace)) {
                        "{"
                    } else {
                        "}"
                    };
                    words.push(Word::literal(text));
                    kinds.push(CondTok::Word(None));
                    self.advance();
                }
                // `[[ a\n&& b\n]]`: newlines inside are blanks.
                Some(tokens::Token::Newline) => {
                    self.advance();
                }
                None => {
                    return Err(
                        self.error_at_token("syntax error: unexpected end of file".to_string())
                    );
                }
                _ => {
                    // Any other token (`;`, `3<`, `|`) is outside the
                    // conditional grammar.
                    kinds.push(CondTok::Op("token"));
                    self.advance();
                }
            }
        }

        if let Err(msg) = check_conditional(&kinds) {
            return Err(Error::parse_at(
                msg,
                self.current_span.start.line,
                self.current_span.start.column,
            ));
        }
        Ok(CompoundCommand::Conditional(words))
    }

    /// Build the `=~` operand from its parts (see [`Lexer::read_cond_regex_parts`]).
    /// Without expansions it is one literal, the regex. Otherwise
    /// `part_quoted` tells the parts that match themselves from regex syntax,
    /// and the interpreter joins them once the values are known.
    fn cond_regex_word(&self, pieces: Vec<CondRegexPiece>) -> Word {
        let mut parts = Vec::new();
        let mut part_quoted = Vec::new();
        for piece in pieces {
            let (new, quoted) = match piece {
                CondRegexPiece::Syntax(text) => (vec![WordPart::Literal(text)], false),
                CondRegexPiece::Literal(text) => (vec![WordPart::Literal(text)], true),
                CondRegexPiece::Quoted(text) => (self.parse_word(text).parts, true),
                CondRegexPiece::Expansion(text) => (self.parse_word(text).parts, false),
            };
            part_quoted.resize(part_quoted.len() + new.len(), quoted);
            parts.extend(new);
        }
        if parts.iter().all(|p| matches!(p, WordPart::Literal(_))) {
            let mut regex = CondRegexText::default();
            for (part, quoted) in parts.iter().zip(part_quoted) {
                if let WordPart::Literal(text) = part {
                    regex.push_source(text, quoted);
                }
            }
            return Word::literal(regex.finish());
        }
        Word {
            parts,
            quoted: false,
            has_unquoted_glob: false,
            part_quoted,
            raw: None,
        }
    }

    /// Collect a regex pattern after =~ in [[ ]], handling parens and special chars.
    fn collect_conditional_regex_pattern(&mut self, first_word: &str) -> String {
        let mut pattern = first_word.to_string();
        self.advance(); // consume the first word

        // Concatenate adjacent tokens that are part of the regex pattern
        loop {
            match &self.current_token {
                Some(tokens::Token::DoubleRightBracket) => break,
                Some(tokens::Token::And) | Some(tokens::Token::Or) => break,
                Some(tokens::Token::LeftParen) => {
                    pattern.push('(');
                    self.advance();
                }
                Some(tokens::Token::RightParen) => {
                    pattern.push(')');
                    self.advance();
                }
                Some(tokens::Token::Word(w))
                | Some(tokens::Token::LiteralWord(w))
                | Some(tokens::Token::QuotedWord(w))
                | Some(tokens::Token::QuotedGlobWord(w)) => {
                    pattern.push_str(w);
                    self.advance();
                }
                _ => break,
            }
        }

        pattern
    }

    /// Check if current token starts with `=` (e.g., Word("=5") from `>=5`).
    /// If so, return the rest of the word after `=`.
    fn current_token_starts_with_eq(&self) -> Option<String> {
        match &self.current_token {
            Some(tokens::Token::Assignment) => Some(String::new()),
            Some(tokens::Token::Word(w)) | Some(tokens::Token::LiteralWord(w)) => {
                w.strip_prefix('=').map(|rest| rest.to_string())
            }
            _ => None,
        }
    }

    fn parse_arithmetic_command(&mut self) -> Result<CompoundCommand> {
        if self.peeked_token.is_none() {
            // Read `(( expr ))` as written (see read_dparen_body); the
            // command keeps that text, so `type` prints it unchanged.
            let saved = self.lexer.clone();
            let body = match self.lexer.read_dparen_body_checked() {
                Ok(body) => body,
                Err(true) => {
                    // `((cmd) ...)`: two subshells, as bash reads it. Re-read
                    // from just after `((`, with the second `(` put back.
                    self.lexer = saved;
                    self.lexer.unread_char('(');
                    self.current_token = Some(tokens::Token::LeftParen);
                    return self.parse_subshell();
                }
                Err(false) => {
                    return Err(self.error_at_token(
                        "unexpected EOF while looking for matching `)'".to_string(),
                    ));
                }
            };
            self.advance();
            return Ok(CompoundCommand::Arithmetic(body));
        }
        self.advance(); // consume '(('

        // Read expression until we find ))
        let mut expr = String::new();
        let mut depth = 1;

        loop {
            match &self.current_token {
                Some(tokens::Token::DoubleLeftParen) => {
                    depth += 1;
                    expr.push_str("((");
                    self.advance();
                }
                Some(tokens::Token::DoubleRightParen) => {
                    depth -= 1;
                    if depth == 0 {
                        self.advance(); // consume '))'
                        break;
                    }
                    expr.push_str("))");
                    self.advance();
                }
                Some(tokens::Token::LeftParen) => {
                    expr.push('(');
                    self.advance();
                }
                Some(tokens::Token::RightParen) => {
                    expr.push(')');
                    self.advance();
                }
                Some(tokens::Token::Word(w))
                | Some(tokens::Token::LiteralWord(w))
                | Some(tokens::Token::QuotedWord(w))
                | Some(tokens::Token::QuotedGlobWord(w)) => {
                    if !expr.is_empty() && !expr.ends_with(' ') && !expr.ends_with('(') {
                        expr.push(' ');
                    }
                    // Quotes are removed inside `((...))`; drop the lexer's
                    // quote-boundary markers so `c["x y"]` keys stay clean.
                    expr.extend(w.chars().filter(|&c| c != '\u{1e}' && c != '\u{1f}'));
                    self.advance();
                }
                Some(tokens::Token::Semicolon) => {
                    expr.push(';');
                    self.advance();
                }
                Some(tokens::Token::Newline) => {
                    self.advance();
                }
                // Handle operators that are normally special tokens but valid in arithmetic
                Some(tokens::Token::RedirectIn) => {
                    self.advance();
                    // Check if next token starts with '=' to form '<='
                    if let Some(rest) = self.current_token_starts_with_eq() {
                        expr.push_str("<=");
                        if !rest.is_empty() {
                            expr.push_str(&rest);
                        }
                        self.advance();
                    } else {
                        expr.push('<');
                    }
                }
                Some(tokens::Token::RedirectOut) => {
                    self.advance();
                    // Check if next token starts with '=' to form '>='
                    if let Some(rest) = self.current_token_starts_with_eq() {
                        expr.push_str(">=");
                        if !rest.is_empty() {
                            expr.push_str(&rest);
                        }
                        self.advance();
                    } else {
                        expr.push('>');
                    }
                }
                Some(tokens::Token::And) => {
                    expr.push_str("&&");
                    self.advance();
                }
                Some(tokens::Token::Or) => {
                    expr.push_str("||");
                    self.advance();
                }
                Some(tokens::Token::Pipe) => {
                    expr.push('|');
                    self.advance();
                }
                Some(tokens::Token::Background) => {
                    expr.push('&');
                    self.advance();
                }
                Some(tokens::Token::Assignment) => {
                    expr.push('=');
                    self.advance();
                }
                // In arithmetic context, N> is a number followed by >, not a fd redirect
                Some(tokens::Token::RedirectFd(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Some(rest) = self.current_token_starts_with_eq() {
                        // N>= → number >= ...
                        expr.push_str(&format!("{}>=", fd));
                        if !rest.is_empty() {
                            expr.push_str(&rest);
                        }
                        self.advance();
                    } else {
                        expr.push_str(&format!("{}>", fd));
                    }
                }
                Some(tokens::Token::RedirectFdAppend(fd)) => {
                    // N>> in arithmetic is N >> (right shift)
                    let fd = *fd;
                    expr.push_str(&format!("{}>>", fd));
                    self.advance();
                }
                Some(tokens::Token::RedirectFdIn(fd)) => {
                    let fd = *fd;
                    self.advance();
                    if let Some(rest) = self.current_token_starts_with_eq() {
                        expr.push_str(&format!("{}<=", fd));
                        if !rest.is_empty() {
                            expr.push_str(&rest);
                        }
                        self.advance();
                    } else {
                        expr.push_str(&format!("{}<", fd));
                    }
                }
                Some(tokens::Token::RedirectAppend) => {
                    // >> in arithmetic is right shift
                    expr.push_str(">>");
                    self.advance();
                }
                None => {
                    return Err(self.error_at_token(
                        "unexpected EOF while looking for matching `)'".to_string(),
                    ));
                }
                _ => {
                    self.advance();
                }
            }
        }

        Ok(CompoundCommand::Arithmetic(expr.trim().to_string()))
    }

    /// Parse function definition with 'function' keyword: function name { body }
    fn parse_function_keyword(&mut self) -> Result<Command> {
        let start_span = self.current_span;
        self.advance(); // consume 'function'
        self.skip_newlines()?;

        // Get function name
        let name = match &self.current_token {
            Some(tokens::Token::Word(w)) => w.clone(),
            _ => return Err(self.error("expected function name")),
        };
        self.enter_function_body();
        let body = self.parse_function_keyword_rest();
        self.leave_function_body();
        let body = body?;
        let end_offset = self.current_command_end_offset();

        Ok(Command::Function(FunctionDef {
            name,
            body: Box::new(body),
            source: self.source_slice(start_span.start.offset, end_offset),
            span: start_span.merge(self.current_span),
        }))
    }

    /// Parse POSIX-style function definition: name() { body }
    fn parse_function_posix(&mut self) -> Result<Command> {
        let start_span = self.current_span;
        // Get function name
        let name = match &self.current_token {
            Some(tokens::Token::Word(w)) => w.clone(),
            _ => return Err(self.error("expected function name")),
        };
        self.advance();

        // Consume ()
        if !matches!(self.current_token, Some(tokens::Token::LeftParen)) {
            return Err(self.error("expected '(' in function definition"));
        }
        self.advance(); // consume '('

        if !matches!(self.current_token, Some(tokens::Token::RightParen)) {
            return Err(self.error("expected ')' in function definition"));
        }
        self.enter_function_body();
        let body = self.parse_function_posix_rest();
        self.leave_function_body();
        let body = body?;
        let end_offset = self.current_command_end_offset();

        Ok(Command::Function(FunctionDef {
            name,
            body: Box::new(body),
            source: self.source_slice(start_span.start.offset, end_offset),
            span: start_span.merge(self.current_span),
        }))
    }

    /// `function name [()] body`, after the name.
    fn parse_function_keyword_rest(&mut self) -> Result<Command> {
        self.advance();
        self.skip_newlines()?;

        // Optional () after name
        if matches!(self.current_token, Some(tokens::Token::LeftParen)) {
            self.advance(); // consume '('
            if !matches!(self.current_token, Some(tokens::Token::RightParen)) {
                return Err(Error::parse(
                    "expected ')' in function definition".to_string(),
                ));
            }
            self.advance(); // consume ')'
            self.skip_newlines()?;
        }
        self.parse_function_body()
    }

    /// `name () body`, from the `)`.
    fn parse_function_posix_rest(&mut self) -> Result<Command> {
        self.advance(); // consume ')'
        self.skip_newlines()?;
        self.parse_function_body()
    }

    /// A function body: any compound command with its redirections
    /// (`f() ( sub )`, `f() if ...; fi`, `f() { ...; } >log`), like bash.
    fn parse_function_body(&mut self) -> Result<Command> {
        let compound_start = match &self.current_token {
            Some(
                tokens::Token::LeftBrace
                | tokens::Token::LeftParen
                | tokens::Token::DoubleLeftParen
                | tokens::Token::DoubleLeftBracket,
            ) => true,
            Some(tokens::Token::Word(w)) => matches!(
                w.as_str(),
                "if" | "for" | "while" | "until" | "case" | "select"
            ),
            _ => false,
        };
        if !compound_start {
            return Err(self.error("expected '{' for function body"));
        }
        match self.parse_command()? {
            Some(cmd) if matches!(*cmd, Command::Compound(..)) => Ok(*cmd),
            _ => Err(self.error("expected '{' for function body")),
        }
    }

    /// Parse commands until a terminating keyword
    fn parse_compound_list(&mut self, terminator: &str) -> Result<Vec<Command>> {
        self.parse_compound_list_until(&[terminator])
    }

    /// Parse commands until one of the terminating keywords
    fn parse_compound_list_until(&mut self, terminators: &[&str]) -> Result<Vec<Command>> {
        let mut commands = Vec::new();

        loop {
            self.skip_newlines()?;

            // Check for terminators
            if let Some(tokens::Token::Word(w)) = &self.current_token
                && terminators.contains(&w.as_str())
            {
                break;
            }

            if self.current_token.is_none() {
                break;
            }

            if let Some(cmd) = self.parse_command_list()? {
                commands.push(*cmd);
            } else {
                break;
            }
        }

        Ok(commands)
    }

    /// Reserved words that cannot start a simple command.
    /// These words are only special in command position, not as arguments.
    const NON_COMMAND_WORDS: &'static [&'static str] =
        &["then", "else", "elif", "fi", "do", "done", "esac", "in"];

    /// Check if a word cannot start a command
    fn is_non_command_word(word: &str) -> bool {
        Self::NON_COMMAND_WORDS.contains(&word)
    }

    /// Check if current token is a specific keyword
    fn is_keyword(&self, keyword: &str) -> bool {
        matches!(&self.current_token, Some(tokens::Token::Word(w)) if w == keyword)
    }

    /// Expect a specific keyword
    fn expect_keyword(&mut self, keyword: &str) -> Result<()> {
        if self.is_keyword(keyword) {
            self.advance();
            Ok(())
        } else {
            Err(self.error(format!("expected '{}'", keyword)))
        }
    }

    /// Strip surrounding quotes from a string value
    /// Split array element text respecting single and double quotes.
    /// Returns Vec of (element_text, was_quoted).
    /// Quoted elements have their outer quotes stripped.
    fn split_array_elements(s: &str) -> Vec<(String, bool)> {
        let mut result = Vec::new();
        let mut current = String::new();
        let mut chars = s.chars().peekable();
        let mut in_double_quote = false;
        let mut in_single_quote = false;
        let mut is_quoted = false;

        while let Some(c) = chars.next() {
            match c {
                '"' if !in_single_quote => {
                    in_double_quote = !in_double_quote;
                    is_quoted = true;
                    // Don't include the quote character in output
                }
                '\'' if !in_double_quote => {
                    in_single_quote = !in_single_quote;
                    is_quoted = true;
                    // Don't include the quote character in output
                }
                '\\' if in_double_quote => {
                    // In double quotes, backslash escapes certain chars
                    if let Some(&next) = chars.peek() {
                        if matches!(next, '$' | '`' | '"' | '\\' | '\n') {
                            current.push(chars.next().unwrap());
                        } else {
                            current.push(c);
                        }
                    } else {
                        current.push(c);
                    }
                }
                c if c.is_ascii_whitespace() && !in_double_quote && !in_single_quote => {
                    if !current.is_empty() {
                        result.push((current.clone(), is_quoted));
                        current.clear();
                        is_quoted = false;
                    }
                }
                _ => {
                    current.push(c);
                }
            }
        }
        if !current.is_empty() {
            result.push((current, is_quoted));
        }
        result
    }

    fn strip_quotes(s: &str) -> &str {
        if s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"'))
                || (s.starts_with('\'') && s.ends_with('\'')))
        {
            return &s[1..s.len() - 1];
        }
        s
    }

    /// Find the assignment operator, ignoring `=` characters inside array subscripts.
    fn assignment_operator_pos(word: &str) -> Option<usize> {
        let mut bracket_depth = 0usize;
        let mut in_single_quote = false;
        let mut in_double_quote = false;
        let mut escaped = false;
        let mut after = 0usize;

        for (pos, c) in word.char_indices() {
            if pos < after {
                continue;
            }
            if escaped {
                escaped = false;
                continue;
            }
            // Backquotes are `$(...)` in a word already; a `` ` `` is text.
            if bracket_depth > 0 && !in_single_quote && c == '$' && starts_command(&word[pos..]) {
                after = pos + closed_command_len(&word[pos..])?;
                continue;
            }

            if bracket_depth > 0 && matches!(c, '\\' | '\x00') {
                escaped = true;
                continue;
            }

            match c {
                '\'' if bracket_depth > 0 && !in_double_quote => {
                    in_single_quote = !in_single_quote;
                }
                '"' if bracket_depth > 0 && !in_single_quote => {
                    in_double_quote = !in_double_quote;
                }
                '[' if !in_single_quote && !in_double_quote => {
                    bracket_depth += 1;
                }
                ']' if bracket_depth > 0 && !in_single_quote && !in_double_quote => {
                    bracket_depth -= 1;
                }
                '=' if bracket_depth == 0 => return Some(pos),
                _ => {}
            }
        }

        None
    }

    /// Check if a word is an assignment (NAME=value, NAME+=value, or NAME[index]=value)
    /// Returns (name, optional_index, value, is_append)
    fn is_assignment(word: &str) -> Option<(&str, Option<&str>, &str, bool)> {
        let eq_pos = Self::assignment_operator_pos(word)?;
        let mut lhs = &word[..eq_pos];
        let is_append = lhs.ends_with('+');
        if is_append {
            lhs = &lhs[..lhs.len() - 1];
        }
        let value = &word[eq_pos + 1..];

        // Check for array subscript: name[index]
        if let Some(bracket_pos) = lhs.find('[') {
            let name = &lhs[..bracket_pos];
            // Validate name
            if name.is_empty() {
                return None;
            }
            let mut chars = name.chars();
            let first = chars.next().unwrap();
            if !first.is_ascii_alphabetic() && first != '_' {
                return None;
            }
            for c in chars {
                if !c.is_ascii_alphanumeric() && c != '_' {
                    return None;
                }
            }
            // Extract index (everything between [ and ])
            if lhs.ends_with(']') {
                let index = &lhs[bracket_pos + 1..lhs.len() - 1];
                return Some((name, Some(index), value, is_append));
            }
        } else {
            // Name must be valid identifier: starts with letter or _, followed by alnum or _
            if lhs.is_empty() {
                return None;
            }
            let mut chars = lhs.chars();
            let first = chars.next().unwrap();
            if !first.is_ascii_alphabetic() && first != '_' {
                return None;
            }
            for c in chars {
                if !c.is_ascii_alphanumeric() && c != '_' {
                    return None;
                }
            }
            return Some((lhs, None, value, is_append));
        }
        None
    }

    /// Report `err` once the command is parsed, unless one came before.
    fn defer_error(&self, err: Error) {
        let first = self.deferred_error.take();
        self.deferred_error.set(first.or(Some(err)));
    }

    /// `))` read as one token where the grammar closes two groups, as in
    /// `(a=(1 2))` or `[[ (a && (b)) ]]`: take the first `)` and leave the
    /// second as the current token. False if there is no `))` here.
    fn take_half_of_double_paren(&mut self) -> bool {
        if !matches!(self.current_token, Some(tokens::Token::DoubleRightParen)) {
            return false;
        }
        self.current_token = Some(tokens::Token::RightParen);
        self.current_span.start.offset += 1;
        self.current_span.start.column += 1;
        self.prev_token_end = self.current_span.start.offset;
        true
    }

    /// Collect array elements between `(` and `)` tokens into a `Vec<Word>`.
    fn collect_array_elements(&mut self) -> Vec<Word> {
        let mut elements = Vec::new();
        // End of the element just parsed (`a=(x<(cmd) y)`).
        let mut join_end = usize::MAX;
        loop {
            if self.current_span.start.offset == join_end {
                match self.join_adjacent_word(&mut elements, &mut []) {
                    Ok(true) => {
                        join_end = self.prev_token_end;
                        continue;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        self.defer_error(err);
                        break;
                    }
                }
            }
            if self.take_half_of_double_paren() {
                break;
            }
            match &self.current_token {
                Some(tokens::Token::RightParen) => {
                    self.advance();
                    break;
                }
                Some(tokens::Token::ProcessSubIn | tokens::Token::ProcessSubOut) => {
                    match self.expect_word() {
                        Ok(word) => elements.push(word),
                        Err(err) => {
                            self.defer_error(err);
                            break;
                        }
                    }
                    join_end = self.prev_token_end;
                }
                Some(tokens::Token::Word(elem))
                | Some(tokens::Token::LiteralWord(elem))
                | Some(tokens::Token::QuotedWord(elem))
                | Some(tokens::Token::QuotedGlobWord(elem)) => {
                    let elem_clone = elem.clone();
                    let word = if matches!(&self.current_token, Some(tokens::Token::LiteralWord(_)))
                    {
                        Word {
                            parts: vec![WordPart::Literal(elem_clone)],
                            quoted: true,
                            has_unquoted_glob: false,
                            part_quoted: Vec::new(),
                            raw: self.current_raw.clone(),
                        }
                    } else if matches!(
                        &self.current_token,
                        Some(tokens::Token::QuotedWord(_)) | Some(tokens::Token::QuotedGlobWord(_))
                    ) {
                        let glob_quoted =
                            matches!(&self.current_token, Some(tokens::Token::QuotedGlobWord(_)));
                        let mut w = self.parse_word(elem_clone);
                        w.quoted = true;
                        // Mixed words like `"x"{1,2}` or `"a"*` keep their unquoted
                        // brace/glob text active, as for command arguments.
                        w.has_unquoted_glob = glob_quoted;
                        w
                    } else {
                        self.parse_word(elem_clone)
                    };
                    elements.push(self.with_raw(word));
                    self.advance();
                    join_end = self.prev_token_end;
                }
                None => {
                    self.current_token = Some(tokens::Token::Error(UNCLOSED_ARRAY.to_string()));
                    break;
                }
                // The caller stops at it.
                Some(tokens::Token::Error(_)) => break,
                // bash: `a=(1 & 2)` is a syntax error at the operator.
                Some(
                    tokens::Token::Semicolon
                    | tokens::Token::DoubleSemicolon
                    | tokens::Token::SemiAmp
                    | tokens::Token::DoubleSemiAmp
                    | tokens::Token::Pipe
                    | tokens::Token::PipeBoth
                    | tokens::Token::And
                    | tokens::Token::Or
                    | tokens::Token::Background
                    | tokens::Token::LeftParen
                    | tokens::Token::DoubleLeftParen
                    | tokens::Token::RedirectOut
                    | tokens::Token::RedirectAppend
                    | tokens::Token::RedirectIn,
                ) => {
                    let err = self.error("unexpected token");
                    self.defer_error(err);
                    self.advance();
                }
                _ => {
                    self.advance();
                }
            }
        }
        elements
    }

    /// Parse the value side of an assignment (`VAR=value`).
    /// Returns `Some((Assignment, needs_advance))` if the current word is an assignment.
    /// The bool indicates whether the caller must call `self.advance()` afterward.
    /// `glob_escaped` marks a `QuotedGlobWord` token: the lexer backslash-
    /// escaped its quoted glob characters, which an assignment (no globbing)
    /// must drop again so `x="a*"b*` stores `a*b*`.
    fn try_parse_assignment(&mut self, w: &str, glob_escaped: bool) -> Option<(Assignment, bool)> {
        let (name, index, value, is_append) = Self::is_assignment(w)?;
        // Source text of the value (after `=`), for function printing.
        let value_raw = self.current_raw.as_deref().map(|raw| {
            let start = match index {
                Some(_) => raw.find("]=").or_else(|| raw.find("]+=")).map(|i| i + 1),
                None => raw.find(['=', '+']),
            }
            .unwrap_or(0);
            let rest = &raw[start..];
            rest.strip_prefix("+=")
                .or_else(|| rest.strip_prefix('='))
                .unwrap_or(rest)
                .to_string()
        });
        let name = name.to_string();
        // A quoted subscript (`a["1"]=x`, `a['2']=x`) keeps its source text:
        // arithmetic drops double quotes but rejects single ones, as bash.
        let index = match index {
            Some(ix) if ix.contains(['\u{1e}', '\u{1f}']) => Some(
                self.source_slice(self.current_span.start.offset, self.current_span.end.offset)
                    .and_then(|raw| Self::raw_subscript(&raw, &name))
                    .unwrap_or_else(|| ix.to_string()),
            ),
            ix => ix.map(|s| s.to_string()),
        };
        let value_str = value.to_string();

        // Array literal in the token itself: arr=(a b c)
        if value_str.starts_with('(') && value_str.ends_with(')') {
            let inner = &value_str[1..value_str.len() - 1];
            let mut elements: Vec<Word> = Self::split_array_elements(inner)
                .into_iter()
                .map(|(s, quoted)| {
                    if quoted {
                        let mut w = self.parse_word(s);
                        w.quoted = true;
                        w
                    } else {
                        self.parse_word(s)
                    }
                })
                .collect();
            if let Some(raw) = value_raw.as_deref() {
                let raw_inner = raw
                    .strip_prefix('(')
                    .and_then(|r| r.strip_suffix(')'))
                    .unwrap_or(raw);
                let raws = split_raw_words(raw_inner);
                if raws.len() == elements.len() {
                    for (elem, r) in elements.iter_mut().zip(raws) {
                        elem.raw = Some(r);
                    }
                }
            }
            return Some((
                Assignment {
                    name,
                    index,
                    value: AssignmentValue::Array(elements),
                    append: is_append,
                },
                true,
            ));
        }

        // Empty value — check for arr=(...) syntax with separate tokens
        if value_str.is_empty() {
            let word_end = self.current_span.end.offset;
            self.advance();
            // `a= (1 2)` is not an array literal: the blank ends the
            // assignment and `(` is then a syntax error (bash).
            if matches!(self.current_token, Some(tokens::Token::LeftParen))
                && self.current_span.start.offset == word_end
            {
                self.advance(); // consume '('
                let elements = self.collect_array_elements();
                return Some((
                    Assignment {
                        name,
                        index,
                        value: AssignmentValue::Array(elements),
                        append: is_append,
                    },
                    false,
                ));
            }
            if matches!(self.current_token, Some(tokens::Token::LeftParen)) {
                let err = self.error("unexpected token");
                self.defer_error(err);
            }
            // Empty assignment: VAR=
            let mut empty = Word::literal("");
            empty.raw = value_raw;
            return Some((
                Assignment {
                    name,
                    index,
                    value: AssignmentValue::Scalar(empty),
                    append: is_append,
                },
                false,
            ));
        }

        // Quoted or plain scalar value
        let mut value_word = if value_str.starts_with('"') && value_str.ends_with('"') {
            let inner = Self::strip_quotes(&value_str);
            let mut w = self.parse_word(inner.to_string());
            w.quoted = true;
            w
        } else if value_str.starts_with('\'') && value_str.ends_with('\'') {
            let inner = Self::strip_quotes(&value_str);
            Word {
                parts: vec![WordPart::Literal(inner.to_string())],
                quoted: true,
                has_unquoted_glob: false,
                part_quoted: Vec::new(),
                raw: None,
            }
        } else {
            let mut w = self.parse_word(value_str);
            if glob_escaped {
                unescape_glob_parts(&mut w.parts);
            }
            w
        };
        value_word.raw = value_raw;
        Some((
            Assignment {
                name,
                index,
                value: AssignmentValue::Scalar(value_word),
                append: is_append,
            },
            true,
        ))
    }

    /// Parse a compound array argument in arg position (e.g. `declare -a arr=(x y z)`).
    /// Called when the current word ends with `=` and the next token is `(`.
    /// Returns the compound word if successful, or `None` if not a compound assignment.
    fn try_parse_compound_array_arg(
        &mut self,
        saved_w: String,
        saved_raw: Option<String>,
    ) -> Option<Word> {
        if !matches!(self.current_token, Some(tokens::Token::LeftParen)) {
            return None;
        }
        let lhs = saved_w.strip_suffix('=')?;
        let (name, append) = match lhs.strip_suffix('+') {
            Some(name) => (name, true),
            None => (lhs, false),
        };
        let base = name.split('[').next().unwrap_or(name);
        let valid = base
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return None;
        }
        let name = name.to_string();
        self.advance(); // consume '('
        let elements = self.collect_array_elements();
        // Source text as written, for `type`/`declare -f`.
        let raw = saved_raw.map(|r| {
            let elems: Vec<&str> = elements
                .iter()
                .map(|e| e.raw.as_deref().unwrap_or(""))
                .collect();
            format!("{r}({})", elems.join(" "))
        });
        Some(Word {
            parts: vec![WordPart::CompoundAssignment {
                name,
                append,
                elements,
            }],
            quoted: true,
            has_unquoted_glob: false,
            part_quoted: Vec::new(),
            raw,
        })
    }

    /// Parse a heredoc redirect (`<<` or `<<-`) and any trailing redirects on the same line.
    // Out of line: its body-reading temporaries must not grow the frame
    // of the recursive command parser.
    #[inline(never)]
    fn parse_heredoc_redirect(
        &mut self,
        redirects: &mut Vec<Redirect>,
        fd_var: Option<String>,
    ) -> Result<()> {
        let (fd, strip_tabs) = match self.current_token {
            Some(tokens::Token::HereDocFd(fd, strip)) => (Some(fd), strip),
            Some(tokens::Token::HereDocStrip) => (None, true),
            _ => (None, false),
        };
        // Capture the delimiter's source text: bash quote-removes it and
        // treats the body as literal when any part of it was quoted
        // (`<<'E'`, `<<\E`, `<<E"OF"`).
        let was_capturing = self.lexer.capture_raw();
        self.lexer.set_capture_raw(true);
        self.advance();
        self.lexer.set_capture_raw(was_capturing);
        // Get the delimiter word and track if it was quoted
        let (delimiter, quoted) = match &self.current_token {
            Some(tokens::Token::Word(w)) => (w.clone(), false),
            Some(tokens::Token::LiteralWord(w)) => (w.clone(), true),
            Some(tokens::Token::QuotedWord(w)) | Some(tokens::Token::QuotedGlobWord(w)) => {
                (w.clone(), true)
            }
            _ => return Err(Error::parse("expected delimiter after <<".to_string())),
        };
        let (delimiter, quoted, printed) = match self.current_raw.as_deref() {
            Some(raw) => {
                let (eof, quoted) = heredoc_eof_from_raw(raw);
                let printed = if quoted {
                    single_quote(&eof)
                } else {
                    eof.clone()
                };
                (eof, quoted, printed)
            }
            None => {
                let printed = if quoted {
                    single_quote(&delimiter)
                } else {
                    delimiter.clone()
                };
                (delimiter, quoted, printed)
            }
        };

        let (content, rest_of_line_chars) = self
            .lexer
            .read_heredoc_with_strip_metered(&delimiter, strip_tabs);
        self.tick_units(rest_of_line_chars)?;

        // Strip leading tabs for <<-
        let content = if strip_tabs {
            let had_trailing_newline = content.ends_with('\n');
            let mut stripped: String = content
                .lines()
                .map(|l: &str| l.trim_start_matches('\t'))
                .collect::<Vec<_>>()
                .join("\n");
            if had_trailing_newline {
                stripped.push('\n');
            }
            stripped
        } else {
            content
        };

        let mut target = if quoted {
            Word::quoted_literal(content.clone())
        } else {
            // A body expands as inside double quotes.
            let mut body =
                self.parse_word(lexer::Lexer::heredoc_body_escapes(&content, self.max_depth));
            body.quoted = true;
            body.part_quoted = Vec::new();
            body
        };
        target.raw = Some(content);

        let kind = if strip_tabs {
            RedirectKind::HereDocStrip
        } else {
            RedirectKind::HereDoc
        };

        redirects.push(Redirect {
            fd,
            fd_var,
            kind,
            target,
            heredoc_delim: Some(printed),
        });

        // Advance so re-injected rest-of-line tokens are picked up
        self.advance();
        Ok(())
    }

    /// `{fd}&>> file` in a simple command. Out of line, like
    /// [`Self::push_append_both`], to keep the recursive parser's frame small.
    #[inline(never)]
    fn parse_append_both(
        &mut self,
        words: &mut Vec<Word>,
        redirects: &mut Vec<Redirect>,
    ) -> Result<()> {
        let fd_var = self.pop_fd_var(words);
        self.advance();
        let target = self.expect_word()?;
        Self::push_append_both(redirects, fd_var, target);
        Ok(())
    }

    /// `&>> file` is `>> file 2>&1` (bash documents it as that). Out of
    /// line so the two `Redirect` temporaries stay off the stack frame of
    /// the recursive command parsers.
    #[inline(never)]
    fn push_append_both(redirects: &mut Vec<Redirect>, fd_var: Option<String>, target: Word) {
        redirects.push(Redirect {
            fd: None,
            fd_var,
            kind: RedirectKind::Append,
            target,
            heredoc_delim: None,
        });
        redirects.push(Redirect {
            fd: Some(2),
            fd_var: None,
            kind: RedirectKind::DupOutput,
            target: Word::literal("1"),
            heredoc_delim: None,
        });
    }

    /// Extract fd-variable name from `{varname}` pattern in the last word.
    /// If the last word is a single literal `{identifier}`, pop it and return the name.
    /// Used for `exec {var}>file` / `exec {var}>&-` syntax.
    ///
    /// Must run while the redirect operator is the current token: like a plain
    /// fd number, the name counts only unquoted and touching the operator, so
    /// `awk '{print}' < file` and `echo {a} > file` keep their argument.
    fn pop_fd_var(&self, words: &mut Vec<Word>) -> Option<String> {
        // `{arr[i]}` lexes as several literal parts, because `[` opens a glob
        // bracket, so the name is read from the parts joined rather than from
        // a single one.
        let joined = words.last().and_then(|last| {
            last.parts
                .iter()
                .map(|part| match part {
                    WordPart::Literal(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Option<String>>()
        });
        if let Some(ref s) = joined
            && Self::is_fd_var_word(s)
            && words.last().is_some_and(|word| !word.quoted)
            && self
                .input
                .get(..self.current_span.start.offset)
                .and_then(|before| before.strip_suffix(s.as_str()))
                .is_some_and(|before| {
                    // Not the tail of a quoted or escaped word (`\{fd}>f`).
                    before.chars().next_back().is_none_or(|c| {
                        c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '`')
                    })
                })
        {
            let var_name = s[1..s.len() - 1].to_string();
            words.pop();
            return Some(var_name);
        }
        None
    }

    /// `{fd}` or `{arr[i]}` (a coproc hands its descriptors out as
    /// `${NAME[0]}` / `${NAME[1]}`, and `exec {NAME[1]}>&-` closes one).
    fn is_fd_var_word(s: &str) -> bool {
        s.starts_with('{')
            && s.ends_with('}')
            && s.len() > 2
            && s[1..s.len() - 1]
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '[' | ']'))
            && s[1..s.len() - 1].starts_with(|c: char| c.is_alphabetic() || c == '_')
    }

    fn parse_simple_command(&mut self) -> Result<Option<SimpleCommand>> {
        self.tick()?;
        self.skip_newlines()?;
        self.check_error_token()?;
        let start_span = self.current_span;

        let mut assignments = Vec::new();
        let mut words = Vec::new();
        let mut redirects = Vec::new();
        // End offset of the word or assignment just parsed (usize::MAX:
        // none); a process substitution touching it joins that word.
        let mut join_end = usize::MAX;

        loop {
            if words.is_empty() {
                // `FOO=1 ll`, `>f ll`: the first word after assignments and
                // redirects is a command name.
                self.expand_command_alias();
            }
            if join_end == self.current_span.start.offset
                && self.join_adjacent_word(&mut words, &mut assignments)?
            {
                join_end = self.prev_token_end;
                continue;
            }
            let counts = (words.len(), assignments.len());
            match &self.current_token {
                Some(
                    tokens::Token::Word(_)
                    | tokens::Token::LiteralWord(_)
                    | tokens::Token::QuotedWord(_)
                    | tokens::Token::QuotedGlobWord(_),
                ) => {
                    if !self.parse_simple_word(&mut words, &mut assignments) {
                        break;
                    }
                }
                Some(tokens::Token::HereDoc)
                | Some(tokens::Token::HereDocStrip)
                | Some(tokens::Token::HereDocFd(..)) => {
                    // Words and redirects may follow on the same line
                    // (`cat <<A <<B`, `paste - <<A 3<<B`, `cat <<A file`).
                    let fd_var = if matches!(self.current_token, Some(tokens::Token::HereDocFd(..)))
                    {
                        None
                    } else {
                        self.pop_fd_var(&mut words)
                    };
                    self.parse_heredoc_redirect(&mut redirects, fd_var)?;
                }
                Some(tokens::Token::ProcessSubIn) | Some(tokens::Token::ProcessSubOut) => {
                    let word = self.expect_word()?;
                    words.push(word);
                }
                Some(
                    tokens::Token::RedirectOut
                    | tokens::Token::Clobber
                    | tokens::Token::RedirectAppend
                    | tokens::Token::RedirectIn
                    | tokens::Token::HereString
                    | tokens::Token::RedirectBoth
                    | tokens::Token::DupOutput
                    | tokens::Token::RedirectFd(_)
                    | tokens::Token::RedirectFdAppend(_)
                    | tokens::Token::DupFd(..)
                    | tokens::Token::DupFdCloseOut(_)
                    | tokens::Token::DupFdWord(_)
                    | tokens::Token::DupInput
                    | tokens::Token::DupFdIn(..)
                    | tokens::Token::DupFdInWord(_)
                    | tokens::Token::DupFdClose(_)
                    | tokens::Token::RedirectFdIn(_)
                    | tokens::Token::RedirectReadWrite
                    | tokens::Token::RedirectFdReadWrite(_)
                    | tokens::Token::HereStringFd(_),
                ) => {
                    self.parse_simple_redirect(&mut words, &mut redirects)?;
                }
                Some(tokens::Token::RedirectBothAppend) => {
                    self.parse_append_both(&mut words, &mut redirects)?;
                }
                // {, } and ]] as arguments (not in command position) are literal words
                Some(
                    tokens::Token::LeftBrace
                    | tokens::Token::RightBrace
                    | tokens::Token::DoubleRightBracket,
                ) if !words.is_empty() => {
                    let sym = match self.current_token {
                        Some(tokens::Token::LeftBrace) => "{",
                        Some(tokens::Token::RightBrace) => "}",
                        _ => "]]",
                    };
                    words.push(Word::literal(sym));
                    self.advance();
                }
                // After an assignment `[[` is no longer a reserved word:
                // `FOO=bar [[ x ]]` runs a command named `[[` (bash: 127).
                Some(tokens::Token::DoubleLeftBracket)
                    if !words.is_empty() || !assignments.is_empty() =>
                {
                    words.push(Word::literal("[["));
                    self.advance();
                }
                // `echo a(b)`, `foo $x() {`: a `(` after a command word is a
                // syntax error in bash, not the start of a subshell.
                Some(tokens::Token::LeftParen) if !words.is_empty() => {
                    return Err(self.error("unexpected token"));
                }
                Some(tokens::Token::Newline)
                | Some(tokens::Token::Semicolon)
                | Some(tokens::Token::Pipe)
                | Some(tokens::Token::And)
                | Some(tokens::Token::Or)
                | None => break,
                _ => break,
            }
            join_end = if words.len() > counts.0 || assignments.len() > counts.1 {
                self.prev_token_end
            } else {
                usize::MAX
            };
        }

        finish_simple_command(
            words,
            assignments,
            redirects,
            start_span.merge(self.current_span),
        )
    }

    /// `x<(true)`, `<(true)x`, `x=<(true)`: a process substitution and the
    /// word text it touches form one word, as in bash. The current token
    /// starts where the last word (or, before the command name, the last
    /// assignment's scalar value) ended. Returns false, consuming nothing,
    /// when the token does not join it.
    #[inline(never)]
    fn join_adjacent_word(
        &mut self,
        words: &mut [Word],
        assignments: &mut [Assignment],
    ) -> Result<bool> {
        let procsub = matches!(
            self.current_token,
            Some(tokens::Token::ProcessSubIn | tokens::Token::ProcessSubOut)
        );
        let word_token = matches!(
            self.current_token,
            Some(
                tokens::Token::Word(_)
                    | tokens::Token::LiteralWord(_)
                    | tokens::Token::QuotedWord(_)
                    | tokens::Token::QuotedGlobWord(_)
            )
        );
        fn target<'w>(
            words: &'w mut [Word],
            assignments: &'w mut [Assignment],
        ) -> Option<&'w mut Word> {
            if words.is_empty() {
                match assignments.last_mut() {
                    Some(Assignment {
                        value: AssignmentValue::Scalar(w),
                        ..
                    }) => Some(w),
                    _ => None,
                }
            } else {
                words.last_mut()
            }
        }
        let Some(prev) = target(words, assignments) else {
            return Ok(false);
        };
        // Two word tokens only touch across a process substitution's `)`.
        let after_procsub = matches!(
            prev.parts.last(),
            Some(WordPart::ProcessSubstitution { .. })
        );
        if !(procsub || (word_token && after_procsub)) {
            return Ok(false);
        }
        let next = self.expect_word()?;
        if let Some(prev) = target(words, assignments) {
            prev.append_word(next);
        }
        Ok(true)
    }

    /// One word of a simple command (outlined to keep the recursive
    /// `parse_simple_command` frame small; `$( )` nesting recurses through it).
    /// Returns false when the word ends the command.
    #[inline(never)]
    fn parse_simple_word(
        &mut self,
        words: &mut Vec<Word>,
        assignments: &mut Vec<Assignment>,
    ) -> bool {
        let (w, is_literal, is_quoted, is_glob_quoted) = match &self.current_token {
            Some(tokens::Token::Word(w)) => (w.clone(), false, false, false),
            Some(tokens::Token::LiteralWord(w)) => (w.clone(), true, false, false),
            Some(tokens::Token::QuotedWord(w)) => (w.clone(), false, true, false),
            Some(tokens::Token::QuotedGlobWord(w)) => (w.clone(), false, true, true),
            _ => return false,
        };
        // Stop if this word cannot start a command (like 'then', 'fi', etc.)
        if words.is_empty() && Self::is_non_command_word(&w) {
            return false;
        }

        // Check for assignment (only before the command name, not for literal words)
        if words.is_empty()
            && !is_literal
            && let Some((assignment, needs_advance)) = self.try_parse_assignment(&w, is_glob_quoted)
        {
            if needs_advance {
                self.advance();
            }
            assignments.push(assignment);
            return true;
        }

        // Handle compound array assignment in arg position:
        // declare -a arr=(x y z) → arr=(x y z) as single arg
        // Only a declaration builtin, `let` or `eval` named directly takes
        // one: bash rejects `builtin declare a=(x)`, `echo a=(x)` and
        // `command typeset a=(x)` at `(`.
        let decl_command = words.first().is_some_and(|w0| {
            !w0.quoted
                && matches!(w0.parts.as_slice(), [WordPart::Literal(n)]
                    if matches!(n.as_str(), "declare" | "typeset" | "local" | "export" | "readonly" | "let" | "eval"))
        });
        if w.ends_with('=') && decl_command {
            return self.parse_declaration_word(words, w, is_literal, is_quoted, is_glob_quoted);
        }

        let word = if is_literal {
            Word {
                parts: vec![WordPart::Literal(w)],
                quoted: true,
                has_unquoted_glob: false,
                part_quoted: Vec::new(),
                raw: self.current_raw.clone(),
            }
        } else {
            let mut word = self.parse_word(w);
            if is_quoted {
                word.quoted = true;
            }
            if is_glob_quoted {
                word.has_unquoted_glob = true;
            }
            word
        };
        words.push(self.with_raw(word));
        self.advance();
        true
    }

    #[inline(never)]
    fn parse_declaration_word(
        &mut self,
        words: &mut Vec<Word>,
        w: String,
        is_literal: bool,
        is_quoted: bool,
        is_glob_quoted: bool,
    ) -> bool {
        let saved_raw = self.current_raw.clone();
        self.advance();
        if let Some(word) = self.try_parse_compound_array_arg(w.clone(), saved_raw.clone()) {
            words.push(word);
            return true;
        }
        // Not a compound assignment — treat as regular word
        let word = if is_literal {
            Word {
                parts: vec![WordPart::Literal(w)],
                quoted: true,
                has_unquoted_glob: false,
                part_quoted: Vec::new(),
                raw: saved_raw.clone(),
            }
        } else {
            let mut word = self.parse_word(w);
            if is_quoted {
                word.quoted = true;
            }
            if is_glob_quoted {
                word.has_unquoted_glob = true;
            }
            word
        };
        let mut word = word;
        word.raw = saved_raw;
        words.push(word);
        true
    }

    /// One redirection of a simple command (outlined, see `parse_simple_word`).
    #[inline(never)]
    fn parse_simple_redirect(
        &mut self,
        words: &mut Vec<Word>,
        redirects: &mut Vec<Redirect>,
    ) -> Result<()> {
        match &self.current_token {
            Some(tokens::Token::RedirectOut) | Some(tokens::Token::Clobber) => {
                let kind = if matches!(&self.current_token, Some(tokens::Token::Clobber)) {
                    RedirectKind::Clobber
                } else {
                    RedirectKind::Output
                };
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectAppend) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind: RedirectKind::Append,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectIn) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind: RedirectKind::Input,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::HereString) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind: RedirectKind::HereString,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectBoth) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind: RedirectKind::OutputBoth,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupOutput) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: if fd_var.is_some() { None } else { Some(1) },
                    fd_var,
                    kind: RedirectKind::DupOutput,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectFd(fd)) => {
                let fd = *fd;
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::Output,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectFdAppend(fd)) => {
                let fd = *fd;
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::Append,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFd(src_fd, dst_fd)) => {
                let src_fd = *src_fd;
                let dst_fd = *dst_fd;
                self.advance();
                redirects.push(Redirect {
                    fd: Some(src_fd),
                    fd_var: None,
                    kind: RedirectKind::DupOutput,
                    target: Word::literal(dst_fd.to_string()),
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFdCloseOut(fd)) => {
                let fd = *fd;
                self.advance();
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::DupOutput,
                    target: Word::literal("-"),
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFdWord(fd)) => {
                let fd = *fd;
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::DupOutput,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFdInWord(fd)) => {
                let fd = *fd;
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::DupInput,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupInput) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: if fd_var.is_some() { None } else { Some(0) },
                    fd_var,
                    kind: RedirectKind::DupInput,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFdIn(src_fd, dst_fd)) => {
                let src_fd = *src_fd;
                let dst_fd = *dst_fd;
                self.advance();
                redirects.push(Redirect {
                    fd: Some(src_fd),
                    fd_var: None,
                    kind: RedirectKind::DupInput,
                    target: Word::literal(dst_fd.to_string()),
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::DupFdClose(fd)) => {
                let fd = *fd;
                self.advance();
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::DupInput,
                    target: Word::literal("-"),
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectFdIn(fd)) => {
                let fd = *fd;
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind: RedirectKind::Input,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectReadWrite) => {
                let fd_var = self.pop_fd_var(words);
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: None,
                    fd_var,
                    kind: RedirectKind::ReadWrite,
                    target,
                    heredoc_delim: None,
                });
            }
            Some(tokens::Token::RedirectFdReadWrite(fd) | tokens::Token::HereStringFd(fd)) => {
                let fd = *fd;
                let kind = if matches!(self.current_token, Some(tokens::Token::HereStringFd(_))) {
                    RedirectKind::HereString
                } else {
                    RedirectKind::ReadWrite
                };
                self.advance();
                let target = self.expect_word()?;
                redirects.push(Redirect {
                    fd: Some(fd),
                    fd_var: None,
                    kind,
                    target,
                    heredoc_delim: None,
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Expect a word token and return it as a Word
    fn expect_word(&mut self) -> Result<Word> {
        match &self.current_token {
            Some(tokens::Token::Word(w)) => {
                let word = self.with_raw(self.parse_word(w.clone()));
                self.advance();
                Ok(word)
            }
            Some(tokens::Token::LiteralWord(w)) => {
                // Single-quoted: no variable expansion
                let word = Word {
                    parts: vec![WordPart::Literal(w.clone())],
                    quoted: true,
                    has_unquoted_glob: false,
                    part_quoted: Vec::new(),
                    raw: self.current_raw.clone(),
                };
                self.advance();
                Ok(word)
            }
            Some(tokens::Token::QuotedWord(w)) | Some(tokens::Token::QuotedGlobWord(w)) => {
                // Double-quoted: parse for variable expansion. Marked quoted
                // as command words are, so a redirect target such as
                // `> one-\*` or `> "$f"` is neither split nor globbed.
                let glob = matches!(&self.current_token, Some(tokens::Token::QuotedGlobWord(_)));
                let mut word = self.parse_word(w.clone());
                word.quoted = true;
                word.has_unquoted_glob |= glob;
                let word = self.with_raw(word);
                self.advance();
                Ok(word)
            }
            Some(tokens::Token::ProcessSubIn) | Some(tokens::Token::ProcessSubOut) => {
                // Process substitution <(cmd) or >(cmd).
                //
                // Issue #1333: extract the body from the original source via span
                // offsets rather than reconstructing a string from the token stream.
                // Token-string reconstruction wraps `QuotedGlobWord` in `"..."`,
                // erasing the unquoted-glob boundary and breaking glob expansion
                // for patterns like `./"$var"*.ext` inside `<(...)`.
                let is_input = matches!(self.current_token, Some(tokens::Token::ProcessSubIn));
                // Span end of the `<(` / `>(` token is exactly the start of the body.
                let body_start_offset = self.current_span.end.offset;
                let body_line = self.current_span.end.line;
                let mut depth = 1;
                let mut body_end_offset = 0;
                // Find the end the way `$(...)` does (quote/case/heredoc
                // aware, see subst_scan), so `<(case a in a) ...;; esac)`
                // does not stop at the pattern's `)`.
                let scanned = self.peeked_token.is_none() && self.lexer.skip_subst_body();
                if scanned {
                    // The closing `)` is one byte, just consumed.
                    body_end_offset = self.lexer.position().offset.saturating_sub(1);
                    depth = 0;
                }
                self.advance();
                if scanned {
                    // The last consumed text is the `)`, not the `<(` token.
                    self.prev_token_end = body_end_offset + 1;
                }

                while depth > 0 {
                    match &self.current_token {
                        Some(tokens::Token::LeftParen) => {
                            depth += 1;
                            self.advance();
                        }
                        Some(tokens::Token::RightParen) => {
                            depth -= 1;
                            if depth == 0 {
                                // Body ends at the start of the matching `)`.
                                body_end_offset = self.current_span.start.offset;
                                self.advance();
                                break;
                            }
                            self.advance();
                        }
                        Some(tokens::Token::ProcessSubIn) | Some(tokens::Token::ProcessSubOut) => {
                            // Nested <( / >( opens another paren level.
                            depth += 1;
                            self.advance();
                        }
                        Some(tokens::Token::Error(_)) => {
                            return Err(self.error("unexpected token"));
                        }
                        None => return Err(self.unclosed_at_end(')')),
                        _ => {
                            self.advance();
                        }
                    }
                }

                let body_len = body_end_offset.saturating_sub(body_start_offset);
                self.tick_units(body_len)?;

                // THREAT[TM-DOS-021]: Charge nested process-substitution parsers
                // against the same depth/fuel/timeout budget. Borrow the original
                // source slice instead of cloning it so nested `<(...)` cannot retain
                // repeated near-full-size String bodies; charge body bytes because the
                // child lexer must rescan whitespace/comments that produce no tokens.
                let inner_result = {
                    let cmd_src = self
                        .input
                        .get(body_start_offset..body_end_offset)
                        .unwrap_or("");
                    let mut inner_parser = self.nested_parser(cmd_src, body_line)?;
                    let mut commands = Vec::new();
                    let result = inner_parser
                        .parse_script_into(&mut commands)
                        .map(|()| commands.into_iter().map(|(cmd, _)| cmd).collect::<Vec<_>>());
                    let raw = (self.function_depth > 0)
                        .then(|| format!("{}({cmd_src})", if is_input { '<' } else { '>' }));
                    (result, inner_parser.fuel.get(), raw)
                };
                let (parse_result, remaining_fuel, raw) = inner_result;
                self.fuel.set(remaining_fuel);
                let commands = match parse_result {
                    Ok(commands) => commands,
                    Err(err) if Self::is_parser_budget_error(&err) => return Err(err),
                    Err(_) => Vec::new(),
                };

                Ok(Word {
                    parts: vec![WordPart::ProcessSubstitution { commands, is_input }],
                    quoted: false,
                    has_unquoted_glob: false,
                    part_quoted: Vec::new(),
                    raw,
                })
            }
            _ => Err(self.error("expected word")),
        }
    }

    fn is_parser_budget_error(err: &Error) -> bool {
        matches!(err, Error::ResourceLimit(_))
    }

    // Helper methods for word handling - kept for potential future use
    #[allow(dead_code)]
    /// Convert current word token to Word (handles Word, LiteralWord, QuotedWord)
    fn current_word_to_word(&self) -> Option<Word> {
        match &self.current_token {
            Some(tokens::Token::Word(w))
            | Some(tokens::Token::QuotedWord(w))
            | Some(tokens::Token::QuotedGlobWord(w)) => Some(self.parse_word(w.clone())),
            Some(tokens::Token::LiteralWord(w)) => Some(Word {
                parts: vec![WordPart::Literal(w.clone())],
                quoted: true,
                has_unquoted_glob: false,
                part_quoted: Vec::new(),
                raw: None,
            }),
            _ => None,
        }
    }

    #[allow(dead_code)]
    /// Get the string content if current token is a word
    fn current_word_str(&self) -> Option<String> {
        match &self.current_token {
            Some(tokens::Token::Word(w))
            | Some(tokens::Token::LiteralWord(w))
            | Some(tokens::Token::QuotedWord(w))
            | Some(tokens::Token::QuotedGlobWord(w)) => Some(w.clone()),
            _ => None,
        }
    }

    /// Parser for a `$(...)` or `<(...)` body that starts on `line`. On the
    /// heap: one lives per nesting level while the inner script parses, so
    /// keeping it out of `parse_word`'s frame leaves room for deep nesting
    /// (TM-DOS-044).
    // THREAT[TM-DOS-021]: Propagate parent parser limits to child parser
    // to prevent depth limit bypass via nested command substitution.
    #[inline(never)]
    fn nested_parser<'b>(&self, src: &'b str, line: usize) -> Result<Box<Parser<'b>>> {
        if self.current_depth >= self.max_depth {
            return Err(Error::ResourceLimit(LimitExceeded::AstTooDeep(
                self.current_depth + 1,
                self.max_depth,
            )));
        }
        let mut parser = Box::new(Parser::with_limits_and_timeout(
            src,
            self.max_depth,
            self.fuel.get(),
            self.timeout,
        ));
        parser.current_depth = self.current_depth + 1;
        parser.started_at = self.started_at;
        parser.execution_budget = self.execution_budget.clone();
        parser.set_options(self.options.clone());
        parser.set_skip_backtick_defer(self.lexer.skip_backtick_defer());
        // Spans count from the outer script's line, so `$LINENO` and error
        // line numbers inside the body match bash.
        let shift = line.saturating_sub(1);
        if shift > 0 {
            parser.lexer.shift_lines(shift);
            parser.current_span.start.line += shift;
            parser.current_span.end.line += shift;
        }
        Ok(parser)
    }

    // THREAT[TM-DOS-044]: This nonrecursive branch has many WordPart
    // temporaries. Keep its frame out of every nested substitution parse.
    #[inline(never)]
    fn parse_braced_parameter(
        &self,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        parts: &mut Vec<WordPart>,
        part_quoted: &mut Vec<bool>,
        in_quoted_segment: bool,
    ) {
        macro_rules! push_part {
            ($part:expr) => {{
                parts.push($part);
                part_quoted.push(in_quoted_segment);
            }};
        }
        // ${VAR} format with possible parameter expansion
        chars.next(); // consume '{'

        if let Some(inner) = bad_brace_parameter(chars) {
            // Bash accepts the word and fails when expanding it.
            for _ in 0..=inner.chars().count() {
                chars.next();
            }
            push_part!(WordPart::BadSubstitution(bad_substitution_text(&inner)));
        } else if chars.peek() == Some(&'#') && !hash_param_with_op(chars) {
            // ${#var} or ${#arr[@]} - length expansion
            chars.next(); // consume '#'
            let mut var_name = String::new();
            while let Some(&c) = chars.peek() {
                if c == '}' || c == '[' {
                    break;
                }
                var_name.push(chars.next().unwrap());
            }
            // Check for array length ${#arr[@]} or ${#arr[*]}
            if chars.peek() == Some(&'[') {
                chars.next(); // consume '['
                let index = read_subscript(chars);
                // Consume closing }
                if chars.peek() == Some(&'}') {
                    chars.next();
                }
                if index == "@" || index == "*" {
                    push_part!(WordPart::ArrayLength(var_name));
                } else {
                    // ${#arr[n]} - length of element (same as ${#arr[n]})
                    push_part!(WordPart::Length(format!("{}[{}]", var_name, index)));
                }
            } else {
                // Consume closing }
                if chars.peek() == Some(&'}') {
                    chars.next();
                }
                if var_name.is_empty() {
                    // `${#}` is `$#`, not a length.
                    push_part!(WordPart::Variable("#".to_string()));
                } else {
                    push_part!(WordPart::Length(var_name));
                }
            }
        } else if chars.peek() == Some(&'!') && !names_last_job(chars) {
            // Check for ${!arr[@]} or ${!arr[*]} - array indices
            // or ${!var} - indirect expansion
            chars.next(); // consume '!'
            let mut var_name = String::new();
            while let Some(&c) = chars.peek() {
                if c == '}'
                    || c == '['
                    || c == '*'
                    || c == '@'
                    || c == ':'
                    || c == '-'
                    || c == '='
                    || c == '+'
                    || c == '?'
                {
                    break;
                }
                // `${!x#y}`, `${!x/a/b}`: an operator ends the name
                // (`${!#}` is still the indirect `$#`).
                if !var_name.is_empty() && matches!(c, '#' | '%' | '/' | '^' | ',' | '~') {
                    break;
                }
                var_name.push(chars.next().unwrap());
            }
            // Check for array indices ${!arr[@]} or ${!arr[*]}
            if chars.peek() == Some(&'[') {
                chars.next(); // consume '['
                let index = read_subscript(chars);
                if chars.peek() == Some(&'}') {
                    chars.next();
                    if index == "@" || index == "*" {
                        push_part!(WordPart::ArrayIndices {
                            name: var_name,
                            star: index == "*",
                        });
                    } else {
                        // `${!a[1]}`: the element names the variable.
                        push_part!(WordPart::IndirectSuffix {
                            name: format!("{var_name}[{index}]"),
                            suffix: String::new(),
                        });
                    }
                } else {
                    // `${!ref[@]:2}`, `${!a[0]#x}`: the elements'
                    // value names the variable the operator applies to.
                    let suffix = self.read_brace_operand(chars);
                    push_part!(WordPart::IndirectSuffix {
                        name: format!("{var_name}[{index}]"),
                        suffix,
                    });
                }
            } else if chars.peek() == Some(&'}') {
                // ${!var} - indirect expansion (no operator)
                chars.next(); // consume '}'
                push_part!(WordPart::IndirectExpansion {
                    name: var_name,
                    operator: None,
                    operand: String::new(),
                    colon_variant: false,
                });
            } else if chars.peek() == Some(&':') {
                // ${!var:op} - indirect expansion with colon operator
                let mut lookahead = chars.clone();
                lookahead.next(); // skip ':'
                if matches!(
                    lookahead.peek(),
                    Some(&'-') | Some(&'=') | Some(&'+') | Some(&'?')
                ) {
                    chars.next(); // consume ':'
                    let op_char = chars.next().unwrap();
                    let operand = self.read_brace_operand(chars);
                    let operator = match op_char {
                        '-' => ParameterOp::UseDefault,
                        '=' => ParameterOp::AssignDefault,
                        '+' => ParameterOp::UseReplacement,
                        '?' => ParameterOp::Error,
                        _ => unreachable!(),
                    };
                    push_part!(WordPart::IndirectExpansion {
                        name: var_name,
                        operator: Some(operator),
                        operand,
                        colon_variant: true,
                    });
                } else {
                    // `${!x:1:2}`: substring of the named variable.
                    let suffix = self.read_brace_operand(chars);
                    push_part!(WordPart::IndirectSuffix {
                        name: var_name,
                        suffix,
                    });
                }
            } else if matches!(
                chars.peek(),
                Some(&'-') | Some(&'=') | Some(&'+') | Some(&'?')
            ) {
                // ${!var-op} - indirect expansion with non-colon operator
                let op_char = chars.next().unwrap();
                let operand = self.read_brace_operand(chars);
                let operator = match op_char {
                    '-' => ParameterOp::UseDefault,
                    '=' => ParameterOp::AssignDefault,
                    '+' => ParameterOp::UseReplacement,
                    '?' => ParameterOp::Error,
                    _ => unreachable!(),
                };
                push_part!(WordPart::IndirectExpansion {
                    name: var_name,
                    operator: Some(operator),
                    operand,
                    colon_variant: false,
                });
            } else {
                // ${!prefix*} or ${!prefix@} - prefix matching
                let suffix = self.read_brace_operand(chars);
                // `${!pre@}` lists names, `${!ref@Q}` transforms what `ref` names.
                if suffix.ends_with('*') || suffix.ends_with('@') {
                    let full_prefix = format!("{}{}", var_name, &suffix[..suffix.len() - 1]);
                    push_part!(WordPart::PrefixMatch {
                        prefix: full_prefix,
                        star: suffix.ends_with('*'),
                    });
                } else {
                    push_part!(WordPart::IndirectSuffix {
                        name: var_name,
                        suffix,
                    });
                }
            }
        } else {
            // Read variable name
            let mut var_name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    var_name.push(chars.next().unwrap());
                } else {
                    break;
                }
            }

            // Handle special parameters: ${@...}, ${*...}, ${-...},
            // ${?...}, ${$...}, ${!...}
            if var_name.is_empty()
                && let Some(&c) = chars.peek()
                && matches!(c, '@' | '*' | '-' | '?' | '$' | '#' | '!')
            {
                var_name.push(chars.next().unwrap());
            }

            // Check for array access ${arr[index]} or ${arr[@]:offset:length}
            // `${arr[i]OP...}` with a pattern/case/transform OP reuses the
            // scalar operator parsing below on the name `arr[i]`.
            let mut subscript_op = false;
            let had_subscript = chars.peek() == Some(&'[');
            if chars.peek() == Some(&'[') {
                chars.next(); // consume '['
                let index = read_subscript(chars);
                // After ], check for operators on array subscripts
                if let Some(&next_c) = chars.peek() {
                    if next_c == ':' {
                        // Peek ahead to distinguish param ops (:- := :+ :?) from slice (:N)
                        let mut lookahead = chars.clone();
                        lookahead.next(); // skip ':'
                        let is_param_op = matches!(
                            lookahead.peek(),
                            Some(&'-') | Some(&'=') | Some(&'+') | Some(&'?')
                        );
                        if is_param_op {
                            chars.next(); // consume ':'
                            let arr_name = format!("{}[{}]", var_name, index);
                            let op_char = chars.next().unwrap();
                            let operand = self.read_brace_operand(chars);
                            let operator = match op_char {
                                '-' => ParameterOp::UseDefault,
                                '=' => ParameterOp::AssignDefault,
                                '+' => ParameterOp::UseReplacement,
                                '?' => ParameterOp::Error,
                                _ => unreachable!(),
                            };
                            push_part!(WordPart::ParameterExpansion {
                                name: arr_name,
                                operator,
                                operand,
                                colon_variant: true,
                            });
                        } else {
                            // Array slice ${arr[@]:offset:length}
                            chars.next(); // consume ':'
                            let offset = read_slice_field(chars, true);
                            let length = if chars.peek() == Some(&':') {
                                chars.next();
                                Some(read_slice_field(chars, false))
                            } else {
                                None
                            };
                            if chars.peek() == Some(&'}') {
                                chars.next();
                            }
                            // `${a[@]:}`: an empty offset is a
                            // bad substitution (bash).
                            if offset.is_empty() && length.is_none() {
                                push_part!(WordPart::BadSubstitution(format!(
                                    "${{{}[{index}]:}}",
                                    std::mem::take(&mut var_name)
                                )));
                            } else {
                                // `${a[@]:o:l}` slices the elements,
                                // `${a[1]:o:l}` the element's text.
                                push_part!(WordPart::Substring {
                                    name: format!("{}[{}]", std::mem::take(&mut var_name), index),
                                    offset,
                                    length,
                                });
                            }
                        }
                    } else if matches!(next_c, '-' | '+' | '=' | '?') {
                        // Non-colon operators on array: ${arr[@]-default}
                        let arr_name = format!("{}[{}]", var_name, index);
                        let op_char = chars.next().unwrap();
                        let operand = self.read_brace_operand(chars);
                        let operator = match op_char {
                            '-' => ParameterOp::UseDefault,
                            '=' => ParameterOp::AssignDefault,
                            '+' => ParameterOp::UseReplacement,
                            '?' => ParameterOp::Error,
                            _ => unreachable!(),
                        };
                        push_part!(WordPart::ParameterExpansion {
                            name: arr_name,
                            operator,
                            operand,
                            colon_variant: false,
                        });
                    } else if matches!(next_c, '#' | '%' | '/' | '^' | ',' | '~' | '@') {
                        var_name = format!("{}[{}]", var_name, index);
                        subscript_op = true;
                    } else {
                        // Plain array access ${arr[index]}
                        if chars.peek() == Some(&'}') {
                            chars.next();
                        }
                        push_part!(WordPart::ArrayAccess {
                            name: std::mem::take(&mut var_name),
                            index,
                        });
                    }
                } else {
                    push_part!(WordPart::ArrayAccess {
                        name: std::mem::take(&mut var_name),
                        index,
                    });
                }
            }
            if (!had_subscript || subscript_op)
                && let Some(&c) = chars.peek()
            {
                // Check for operator
                match c {
                    ':' => {
                        chars.next(); // consume ':'
                        match chars.peek() {
                            Some(&'-') | Some(&'=') | Some(&'+') | Some(&'?') => {
                                let op_char = chars.next().unwrap();
                                let operand = self.read_brace_operand(chars);
                                let operator = match op_char {
                                    '-' => ParameterOp::UseDefault,
                                    '=' => ParameterOp::AssignDefault,
                                    '+' => ParameterOp::UseReplacement,
                                    '?' => ParameterOp::Error,
                                    _ => unreachable!(),
                                };
                                push_part!(WordPart::ParameterExpansion {
                                    name: var_name,
                                    operator,
                                    operand,
                                    colon_variant: true,
                                });
                            }
                            _ => {
                                // Substring extraction ${var:offset} or ${var:offset:length}
                                let offset = read_slice_field(chars, true);
                                let length = if chars.peek() == Some(&':') {
                                    chars.next(); // consume ':'
                                    Some(read_slice_field(chars, false))
                                } else {
                                    None
                                };
                                if chars.peek() == Some(&'}') {
                                    chars.next();
                                }
                                if offset.is_empty() && length.is_none() {
                                    push_part!(WordPart::BadSubstitution(format!(
                                        "${{{var_name}:}}"
                                    )));
                                } else {
                                    push_part!(WordPart::Substring {
                                        name: var_name,
                                        offset,
                                        length,
                                    });
                                }
                            }
                        }
                    }
                    // Non-colon test operators: ${var-default}, ${var+alt}, ${var=assign}, ${var?err}
                    '-' | '=' | '+' | '?' => {
                        let op_char = chars.next().unwrap();
                        let operand = self.read_brace_operand(chars);
                        let operator = match op_char {
                            '-' => ParameterOp::UseDefault,
                            '=' => ParameterOp::AssignDefault,
                            '+' => ParameterOp::UseReplacement,
                            '?' => ParameterOp::Error,
                            _ => unreachable!(),
                        };
                        push_part!(WordPart::ParameterExpansion {
                            name: var_name,
                            operator,
                            operand,
                            colon_variant: false,
                        });
                    }
                    '#' => {
                        chars.next();
                        if chars.peek() == Some(&'#') {
                            chars.next();
                            let op = self.read_brace_operand(chars);
                            push_part!(WordPart::ParameterExpansion {
                                name: var_name,
                                operator: ParameterOp::RemovePrefixLong,
                                operand: op,
                                colon_variant: false,
                            });
                        } else {
                            let op = self.read_brace_operand(chars);
                            push_part!(WordPart::ParameterExpansion {
                                name: var_name,
                                operator: ParameterOp::RemovePrefixShort,
                                operand: op,
                                colon_variant: false,
                            });
                        }
                    }
                    '%' => {
                        chars.next();
                        if chars.peek() == Some(&'%') {
                            chars.next();
                            let op = self.read_brace_operand(chars);
                            push_part!(WordPart::ParameterExpansion {
                                name: var_name,
                                operator: ParameterOp::RemoveSuffixLong,
                                operand: op,
                                colon_variant: false,
                            });
                        } else {
                            let op = self.read_brace_operand(chars);
                            push_part!(WordPart::ParameterExpansion {
                                name: var_name,
                                operator: ParameterOp::RemoveSuffixShort,
                                operand: op,
                                colon_variant: false,
                            });
                        }
                    }
                    '/' => {
                        chars.next();
                        let replace_all = if chars.peek() == Some(&'/') {
                            chars.next();
                            true
                        } else {
                            false
                        };
                        let mut pattern = String::new();
                        // `${x///}`, `${x////c}`: the pattern
                        // cannot be empty, so a `/` right after
                        // `//` is the pattern itself.
                        if replace_all && chars.peek() == Some(&'/') {
                            chars.next();
                            pattern.push('/');
                        }
                        let mut in_dq = false;
                        while let Some(&ch) = chars.peek() {
                            if ch == '\x00' {
                                pattern.push(chars.next().unwrap());
                                if let Some(n) = chars.next() {
                                    pattern.push(n);
                                }
                                continue;
                            }
                            if ch == '$' {
                                self.copy_nested_expansion(chars, &mut pattern);
                                continue;
                            }
                            if ch == '"' {
                                in_dq = !in_dq;
                            } else if !in_dq && (ch == '/' || ch == '}') {
                                break;
                            }
                            if ch == '\\' {
                                chars.next();
                                if let Some(&next) = chars.peek()
                                    && next == '/'
                                {
                                    pattern.push(chars.next().unwrap());
                                    continue;
                                }
                                pattern.push('\\');
                                if let Some(n) = chars.next() {
                                    pattern.push(n);
                                }
                                continue;
                            }
                            pattern.push(chars.next().unwrap());
                        }
                        let replacement = if chars.peek() == Some(&'/') {
                            chars.next();
                            let mut repl = String::new();
                            let mut in_dq = false;
                            while let Some(&ch) = chars.peek() {
                                if ch == '\x00' {
                                    repl.push(chars.next().unwrap());
                                    if let Some(n) = chars.next() {
                                        repl.push(n);
                                    }
                                    continue;
                                }
                                if ch == '$' {
                                    self.copy_nested_expansion(chars, &mut repl);
                                    continue;
                                }
                                if ch == '"' {
                                    in_dq = !in_dq;
                                } else if ch == '\'' && !in_dq {
                                    // `"${y/b/'}'}"`: a single-quoted span
                                    // hides `}`; the expansion quote-removes it.
                                    repl.push(chars.next().unwrap());
                                    for q in chars.by_ref() {
                                        repl.push(q);
                                        if q == '\'' {
                                            break;
                                        }
                                    }
                                    continue;
                                } else if ch == '\\' {
                                    repl.push(chars.next().unwrap());
                                    if let Some(n) = chars.next() {
                                        // `\/` is a literal slash, as in the
                                        // pattern (bash removes the backslash).
                                        if n == '/' {
                                            repl.pop();
                                        }
                                        repl.push(n);
                                    }
                                    continue;
                                } else if !in_dq && ch == '}' {
                                    break;
                                }
                                repl.push(chars.next().unwrap());
                            }
                            repl
                        } else {
                            String::new()
                        };
                        if chars.peek() == Some(&'}') {
                            chars.next();
                        }
                        let op = if replace_all {
                            ParameterOp::ReplaceAll {
                                pattern,
                                replacement,
                            }
                        } else {
                            ParameterOp::ReplaceFirst {
                                pattern,
                                replacement,
                            }
                        };
                        push_part!(WordPart::ParameterExpansion {
                            name: var_name,
                            operator: op,
                            operand: String::new(),
                            colon_variant: false,
                        });
                    }
                    '^' => {
                        chars.next();
                        let op = if chars.peek() == Some(&'^') {
                            chars.next();
                            ParameterOp::UpperAll
                        } else {
                            ParameterOp::UpperFirst
                        };
                        // `${v^^pat}`: only characters matching `pat`.
                        let operand = self.read_brace_operand(chars);
                        push_part!(WordPart::ParameterExpansion {
                            name: var_name,
                            operator: op,
                            operand,
                            colon_variant: false,
                        });
                    }
                    '~' => {
                        // `${v~}` / `${v~~}`: toggle case (undocumented
                        // in the bash manual, supported by bash 4+).
                        chars.next();
                        let op = if chars.peek() == Some(&'~') {
                            chars.next();
                            ParameterOp::ToggleAll
                        } else {
                            ParameterOp::ToggleFirst
                        };
                        let operand = self.read_brace_operand(chars);
                        push_part!(WordPart::ParameterExpansion {
                            name: var_name,
                            operator: op,
                            operand,
                            colon_variant: false,
                        });
                    }
                    ',' => {
                        chars.next();
                        let op = if chars.peek() == Some(&',') {
                            chars.next();
                            ParameterOp::LowerAll
                        } else {
                            ParameterOp::LowerFirst
                        };
                        // `${v^^pat}`: only characters matching `pat`.
                        let operand = self.read_brace_operand(chars);
                        push_part!(WordPart::ParameterExpansion {
                            name: var_name,
                            operator: op,
                            operand,
                            colon_variant: false,
                        });
                    }
                    '@' => {
                        chars.next();
                        let operator = self.read_brace_operand(chars);
                        push_part!(transformation_part(var_name, &operator));
                    }
                    '}' => {
                        chars.next();
                        if !var_name.is_empty() {
                            push_part!(WordPart::Variable(var_name));
                        }
                    }
                    _ => {
                        while let Some(&ch) = chars.peek() {
                            if ch == '}' {
                                chars.next();
                                break;
                            }
                            chars.next();
                        }
                        if !var_name.is_empty() {
                            push_part!(WordPart::Variable(var_name));
                        }
                    }
                }
            } else if !had_subscript && !var_name.is_empty() {
                push_part!(WordPart::Variable(var_name));
            }
        }
    }

    fn parse_word(&self, s: String) -> Word {
        let mut parts = Vec::new();
        let mut open_bracket = false;
        let mut part_quoted = Vec::new();
        let mut chars = s.chars().peekable();
        let mut current = String::new();
        let mut in_quoted_segment = false;
        // Parts count when the current quoted segment opened, to spot `""`.
        let mut segment_start = 0usize;
        let mut has_empty_quoted = false;
        let mut saw_quote_marker = false;
        macro_rules! push_part {
            ($part:expr) => {{
                parts.push($part);
                part_quoted.push(in_quoted_segment);
            }};
        }

        while let Some(ch) = chars.next() {
            if ch == '\x00' {
                // NUL sentinel from lexer: next char is a literal (escaped in source).
                if let Some(literal_ch) = chars.next() {
                    if literal_ch == '~'
                        && !in_quoted_segment
                        && (current.is_empty() || current.ends_with([':', '=']))
                    {
                        // `\~` where a tilde prefix could start: a quoted
                        // part, so it never tilde-expands.
                        if !current.is_empty() {
                            push_part!(WordPart::Literal(std::mem::take(&mut current)));
                        }
                        parts.push(WordPart::Literal("~".to_string()));
                        part_quoted.push(true);
                    } else {
                        current.push(literal_ch);
                    }
                }
            } else if ch == '\u{1e}' || ch == '\u{1f}' {
                // A quote boundary ends the literal run, so `part_quoted`
                // records which literal text was quoted (brace expansion
                // only sees unquoted literals).
                let quoted = ch == '\u{1e}';
                saw_quote_marker = true;
                if quoted != in_quoted_segment && !current.is_empty() {
                    push_part!(WordPart::Literal(std::mem::take(&mut current)));
                } else if !quoted && in_quoted_segment && parts.len() == segment_start {
                    // An empty quoted segment (`$x""`): keep it as an empty
                    // quoted part so field splitting can still make a field.
                    push_part!(WordPart::Literal(String::new()));
                    has_empty_quoted = true;
                }
                if quoted && !in_quoted_segment {
                    segment_start = parts.len();
                }
                in_quoted_segment = quoted;
            } else if ch == '$' {
                // Flush current literal
                if !current.is_empty() {
                    push_part!(WordPart::Literal(std::mem::take(&mut current)));
                }

                // Check for $'...' - ANSI-C quoting
                if chars.peek() == Some(&'\'') {
                    chars.next(); // consume opening '
                    let mut ansi = String::new();
                    while let Some(c) = chars.next() {
                        if c == '\'' {
                            break;
                        }
                        if c == '\\' {
                            if let Some(esc) = chars.next() {
                                match esc {
                                    'n' => ansi.push('\n'),
                                    't' => ansi.push('\t'),
                                    'r' => ansi.push('\r'),
                                    'a' => ansi.push('\x07'),
                                    'b' => ansi.push('\x08'),
                                    'e' | 'E' => ansi.push('\x1B'),
                                    '\\' => ansi.push('\\'),
                                    '\'' => ansi.push('\''),
                                    _ => {
                                        ansi.push('\\');
                                        ansi.push(esc);
                                    }
                                }
                            }
                        } else {
                            ansi.push(c);
                        }
                    }
                    push_part!(WordPart::Literal(ansi));
                } else if chars.peek() == Some(&'(') {
                    // Check for $( - command substitution or arithmetic
                    chars.next(); // consume first '('

                    // Check for $(( - arithmetic expansion
                    if chars.peek() == Some(&'(') {
                        chars.next(); // consume second '('
                        let mut expr = String::new();
                        let mut depth = 2;
                        for c in chars.by_ref() {
                            if c == '(' {
                                depth += 1;
                                expr.push(c);
                            } else if c == ')' {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                                expr.push(c);
                            } else {
                                expr.push(c);
                            }
                        }
                        // Remove trailing ) if present
                        if expr.ends_with(')') {
                            expr.pop();
                        }
                        push_part!(WordPart::ArithmeticExpansion(expr));
                    } else {
                        // Command substitution $(...): quote/heredoc-aware end.
                        let mut cmd_str = String::new();
                        let mut scanner = subst_scan::SubstScanner::new();
                        for c in chars.by_ref() {
                            if scanner.feed(c) == subst_scan::Step::Close {
                                break;
                            }
                            cmd_str.push(c);
                        }
                        // A failed inner parse must never make the part vanish:
                        // dropping it splices the literals on either side into a
                        // word that appears nowhere in the source (`a$(|)b` ->
                        // `ab`), which `analysis` would then report to a host
                        // permission gate as a real command name. Keep the part
                        // so the word stays non-literal, and remember the error so
                        // `parse_script` can reject the script like bash does.
                        let nested_result =
                            match self.nested_parser(&cmd_str, self.current_span.start.line) {
                                Ok(mut parser) => {
                                    let res = parser.parse_inner();
                                    // THREAT[TM-DOS-024]: Charge parent parser for
                                    // fuel consumed inside `$(...)` so sibling
                                    // substitutions cannot each get a fresh budget.
                                    self.fuel.set(parser.fuel.get());
                                    res
                                }
                                Err(err) => Err(err),
                            };
                        match nested_result {
                            Ok(script) => {
                                push_part!(WordPart::CommandSubstitution(script.commands));
                            }
                            Err(err) => {
                                push_part!(WordPart::CommandSubstitution(Vec::new()));
                                // Keep the first error; `take` would drop it.
                                let first = self.deferred_error.take();
                                self.deferred_error.set(first.or(Some(err)));
                            }
                        }
                    }
                } else if chars.peek() == Some(&'[') {
                    // The lexer writes `$[expr]` as `$((expr))`; text that did
                    // not pass it (an associative key) still has this form.
                    // One search to the end is enough: a word full of open
                    // `$[` must not start one at each.
                    match (!open_bracket)
                        .then(|| dollar_bracket_body(&chars))
                        .flatten()
                    {
                        Some((expr, rest)) => {
                            chars = rest;
                            push_part!(WordPart::ArithmeticExpansion(expr));
                        }
                        None => {
                            open_bracket = true;
                            current.push('$');
                        }
                    }
                } else if chars.peek() == Some(&'{') {
                    self.parse_braced_parameter(
                        &mut chars,
                        &mut parts,
                        &mut part_quoted,
                        in_quoted_segment,
                    );
                } else if let Some(&c) = chars.peek() {
                    // Check for special single-character variables ($?, $#, $@, $*, $!, $$, $-, $0-$9)
                    if matches!(c, '?' | '#' | '@' | '*' | '!' | '$' | '-') || c.is_ascii_digit() {
                        push_part!(WordPart::Variable(chars.next().unwrap().to_string()));
                    } else {
                        // $VAR format
                        let mut var_name = String::new();
                        while let Some(&c) = chars.peek() {
                            if c.is_ascii_alphanumeric() || c == '_' {
                                var_name.push(chars.next().unwrap());
                            } else {
                                break;
                            }
                        }
                        if !var_name.is_empty() {
                            push_part!(WordPart::Variable(var_name));
                        } else {
                            // Just a literal $
                            current.push('$');
                        }
                    }
                } else {
                    // Just a literal $ at end
                    current.push('$');
                }
            } else {
                current.push(ch);
            }
        }

        // Flush remaining literal
        if !current.is_empty() {
            push_part!(WordPart::Literal(current));
        }

        finish_word(
            parts,
            part_quoted,
            has_empty_quoted,
            saw_quote_marker,
            in_quoted_segment,
        )
    }

    /// Copy one `$`, with all of the `${...}` or `$(...)` that it starts: the
    /// `/`, `}` and quotes in there are not the enclosing operand's.
    fn copy_nested_expansion(
        &self,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        out: &mut String,
    ) {
        out.extend(chars.next());
        match chars.peek() {
            Some('(') => copy_paren_expansion(chars, out),
            Some('{') => {
                out.extend(chars.next());
                out.push_str(&self.read_brace_operand(chars));
                out.push('}');
            }
            _ => {}
        }
    }

    /// Read operand for brace expansion (everything until closing brace)
    fn read_brace_operand(&self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
        let mut operand = String::new();
        let mut depth = 1; // Track nested braces
        while let Some(&c) = chars.peek() {
            if c == '\x00' {
                // Lexer escape: keep the pair, never count the escaped char.
                operand.push(chars.next().unwrap());
                if let Some(n) = chars.next() {
                    operand.push(n);
                }
            } else if c == '$' {
                operand.push(chars.next().unwrap());
                if chars.peek() == Some(&'(') {
                    // `${x:-$(echo })}`: the substitution owns its braces.
                    copy_paren_expansion(chars, &mut operand);
                }
            } else if c == '{' {
                depth += 1;
                // THREAT[TM-DOS-022]: Enforce AST nesting ceiling inside brace
                // parameter operands so nested `${a:-${b:-...}}` cannot bypass
                // `max_ast_depth` and overflow the runtime expansion stack.
                if self.current_depth.saturating_add(depth) > self.max_depth {
                    let first = self.deferred_error.take();
                    self.deferred_error.set(first.or_else(|| {
                        Some(Error::ResourceLimit(LimitExceeded::AstTooDeep(
                            self.current_depth.saturating_add(depth),
                            self.max_depth,
                        )))
                    }));
                    chars.by_ref().for_each(drop);
                    break;
                }
                operand.push(chars.next().unwrap());
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    chars.next(); // consume closing }
                    break;
                }
                operand.push(chars.next().unwrap());
            } else {
                operand.push(chars.next().unwrap());
            }
        }
        operand
    }
}

/// `a |& b` is `a 2>&1 | b`: append the dup to `a`. Out of line to keep
/// the recursive `parse_pipeline` frame small (TM-DOS-044).
#[inline(never)]
fn add_stderr_to_pipe(cmd: &mut Command) {
    let dup = Redirect {
        fd: Some(2),
        fd_var: None,
        kind: RedirectKind::DupOutput,
        target: Word::literal("1"),
        heredoc_delim: None,
    };
    match cmd {
        Command::Simple(sc) => sc.redirects.push(dup),
        Command::Compound(_, redirects) => redirects.push(dup),
        _ => {}
    }
}

// AST assembly runs after recursive parsing returns, keeping its temporaries
// off the recursive grammar frames (TM-DOS-044).
#[inline(never)]
fn finish_command_list(
    first: Option<Box<Command>>,
    mut rest: Vec<(ListOperator, Command)>,
    span: Span,
) -> Result<Option<Box<Command>>> {
    let Some(first) = first else {
        return Ok(None);
    };
    if rest.is_empty() {
        Ok(Some(first))
    } else {
        rest.shrink_to_fit();
        Ok(Some(Box::new(Command::List(CommandList {
            first,
            rest,
            span,
        }))))
    }
}

#[inline(never)]
fn finish_pipeline(
    mut commands: Vec<Command>,
    negated: bool,
    span: Span,
) -> Result<Option<Box<Command>>> {
    commands.shrink_to_fit();
    Ok(Some(Box::new(Command::Pipeline(Pipeline {
        negated,
        commands,
        span,
    }))))
}

#[inline(never)]
fn finish_word(
    mut parts: Vec<WordPart>,
    mut part_quoted: Vec<bool>,
    has_empty_quoted: bool,
    saw_quote_marker: bool,
    in_quoted_segment: bool,
) -> Word {
    // Empty quoted parts only matter next to an unquoted expansion
    // (`""$x""` keeps empty fields) or a quoted `@` expansion (`"$@"""`
    // is one empty field when there are no positional parameters);
    // elsewhere drop them so the word keeps its plain shape.
    if has_empty_quoted {
        let unquoted_expansion = parts
            .iter()
            .zip(&part_quoted)
            .any(|(p, q)| !*q && !matches!(p, WordPart::Literal(_)));
        let quoted_at = parts.iter().zip(&part_quoted).any(|(p, q)| {
            *q && match p {
                WordPart::Variable(name) => name == "@",
                WordPart::ArrayAccess { index, .. } => index == "@",
                WordPart::ParameterExpansion { name, .. }
                | WordPart::Transformation { name, .. }
                | WordPart::Substring { name, .. } => name == "@" || name.ends_with("[@]"),
                _ => false,
            }
        });
        // `{X,,Y,}''`: brace items next to the empty quotes are words
        // even when empty.
        let brace_candidate = parts
            .iter()
            .zip(&part_quoted)
            .any(|(p, q)| !*q && matches!(p, WordPart::Literal(t) if t.contains('{')));
        if !unquoted_expansion && !quoted_at && !brace_candidate {
            let mut kept_parts = Vec::with_capacity(parts.len());
            let mut kept_quoted = Vec::with_capacity(parts.len());
            for (p, q) in parts.into_iter().zip(part_quoted) {
                if !matches!(&p, WordPart::Literal(s) if s.is_empty()) {
                    kept_parts.push(p);
                    kept_quoted.push(q);
                }
            }
            parts = kept_parts;
            part_quoted = kept_quoted;
        }
    }

    // If no parts, create an empty literal
    if parts.is_empty() {
        parts.push(WordPart::Literal(String::new()));
        part_quoted.push(in_quoted_segment);
    }

    // Every part quoted (`'a'"$x"`, `"$x"""`): the word is quoted, so its
    // expansions are not field-split.
    let quoted = saw_quote_marker && part_quoted.iter().all(|q| *q);
    // A vector grows to four parts at the first push, and nearly every word
    // has one. The tree lives as long as its function, so give that back:
    // it is most of the size of parsed code (TM-DOS-167).
    parts.shrink_to_fit();
    part_quoted.shrink_to_fit();
    Word {
        parts,
        quoted,
        has_unquoted_glob: false,
        part_quoted,
        raw: None,
    }
}

// AST assembly runs after recursive parsing returns, keeping its temporaries
// off the recursive grammar frames (TM-DOS-044).
#[inline(never)]
fn finish_simple_command(
    mut words: Vec<Word>,
    mut assignments: Vec<Assignment>,
    mut redirects: Vec<Redirect>,
    span: Span,
) -> Result<Option<SimpleCommand>> {
    assignments.shrink_to_fit();
    redirects.shrink_to_fit();
    // Handle assignment-only and redirect-only commands (`VAR=value`,
    // `< file`, `> file`): bash runs them as null commands that still
    // perform their assignments/redirections (#2448: `$(<file)`).
    if words.is_empty() && (!assignments.is_empty() || !redirects.is_empty()) {
        return Ok(Some(SimpleCommand {
            name: Word::literal(""),
            args: Vec::new(),
            redirects,
            assignments,
            span,
        }));
    }

    if words.is_empty() {
        return Ok(None);
    }

    let name = words.remove(0);
    words.shrink_to_fit();
    let args = words;

    Ok(Some(SimpleCommand {
        name,
        args,
        redirects,
        assignments,
        span,
    }))
}

/// `cmd &` before a closing keyword: an empty command carrying the `&`.
/// Keep its `Command` temporary off the recursive list frame (TM-DOS-044).
#[inline(never)]
fn empty_background(span: Span) -> (ListOperator, Command) {
    (
        ListOperator::Background,
        Command::Simple(SimpleCommand {
            name: Word::literal(""),
            args: vec![],
            redirects: vec![],
            assignments: vec![],
            span,
        }),
    )
}

/// Consume a subscript after `[`, preserving its source text in `emit`.
/// THREAT[TM-DOS-135]: admission and parameter parsing must agree on its end.
fn scan_parameter_subscript(
    chars: &mut impl Iterator<Item = char>,
    mut emit: impl FnMut(char),
) -> Option<usize> {
    let mut brackets = 0usize;
    let mut braces = 0usize;
    let mut quote = None;
    let mut escaped = false;
    let mut consumed = 0usize;
    // `$`, then `$(`, was just read. What follows `$(` is a command, unless
    // it is the second `(` of `$((`.
    let mut dollar = false;
    let mut opened = false;
    while let Some(c) = chars.next() {
        consumed += c.len_utf8();
        let was_dollar = std::mem::take(&mut dollar);
        let in_command = std::mem::take(&mut opened) && c != '(';
        if in_command || (c == '`' && !escaped && quote != Some('\'')) {
            // Quotes and brackets of a command are its own: `# it's`.
            emit(c);
            let mut rest = chars.by_ref().inspect(|c| consumed += c.len_utf8());
            if in_command {
                skip_command_body(c, &mut rest, &mut emit)?;
            } else {
                skip_backtick_body(&mut rest, &mut emit)?;
            }
            continue;
        }
        if escaped {
            escaped = false;
        } else {
            dollar = c == '$' && quote != Some('\'');
            opened = c == '(' && was_dollar;
            match (quote, c) {
                (Some('\''), '\'') => quote = None,
                (Some('\''), _) => {}
                (_, '\\' | '\x00') => escaped = true,
                (Some('"'), '"') => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '{') => braces += 1,
                (None, '}') => braces = braces.saturating_sub(1),
                (None, '[') => brackets += 1,
                (None, ']') if brackets == 0 && braces == 0 => return Some(consumed),
                (None, ']') => brackets = brackets.saturating_sub(1),
                _ => {}
            }
        }
        emit(c);
    }
    None
}

/// Pass on a `$(...)` body, whose `first` character was emitted, with its `)`.
/// `None` when it does not close.
fn skip_command_body(
    first: char,
    chars: &mut impl Iterator<Item = char>,
    emit: &mut impl FnMut(char),
) -> Option<()> {
    let mut scanner = subst_scan::SubstScanner::new();
    // `$()` is empty.
    let mut step = scanner.feed(first);
    while step != subst_scan::Step::Close {
        let c = chars.next()?;
        emit(c);
        step = scanner.feed(c);
    }
    Some(())
}

/// Pass on the text up to the closing `` ` `` and that itself.
fn skip_backtick_body(
    chars: &mut impl Iterator<Item = char>,
    emit: &mut impl FnMut(char),
) -> Option<()> {
    loop {
        let c = chars.next()?;
        emit(c);
        match c {
            '`' => return Some(()),
            '\\' => emit(chars.next()?),
            _ => {}
        }
    }
}

/// Whether `text` starts with `` ` `` or `$(`, but not `$((`: a command, whose
/// quotes and brackets are its own.
fn starts_command(text: &str) -> bool {
    text.starts_with('`') || (text.starts_with("$(") && !text.starts_with("$(("))
}

/// Byte length of the command that `text` starts with ([`starts_command`]).
/// `None` when it does not close, so that a caller stops there and does not
/// scan the rest once for every `$(` in it.
fn closed_command_len(text: &str) -> Option<usize> {
    let mut len = 0usize;
    let mut emit = |c: char| len += c.len_utf8();
    let mut chars = text.chars();
    if chars.next()? == '`' {
        emit('`');
        skip_backtick_body(&mut chars, &mut emit)?;
    } else {
        chars.next()?;
        emit('$');
        emit('(');
        let first = chars.next()?;
        emit(first);
        skip_command_body(first, &mut chars, &mut emit)?;
    }
    Some(len)
}

/// `${!}`, `${!-x}`, `${!:0:2}`: nothing or an operator follows the `!`, so this is
/// `$!` itself and not an indirect expansion.
fn names_last_job(chars: &std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    matches!(
        chars.clone().nth(1),
        Some('}' | '-' | ':' | '=' | '+' | '?' | '%' | '/' | '^' | ',')
    )
}

/// The text of a subscript, after its `[` was consumed, without surrounding
/// quotes (`"foo"` is `foo`). Single quotes that hold `$x` or `$(cmd)` as
/// plain text are kept.
fn read_subscript(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut index = String::new();
    scan_parameter_subscript(chars, |c| index.push(c));
    if index.len() >= 2
        && ((index.starts_with('"')
            && index.ends_with('"')
            && !index[1..index.len() - 1].contains(['\'', '\\', '"']))
            || (index.starts_with('\'')
                && index.ends_with('\'')
                && !index.contains(['$', '`', '\\', '"'])))
    {
        index = index[1..index.len() - 1].to_string();
    }
    index
}

/// Copy the rest of `$(...)` or `$((...))`, after its `$` was copied.
fn copy_paren_expansion(chars: &mut impl Iterator<Item = char>, out: &mut String) {
    let Some(open) = chars.next() else { return };
    out.push(open);
    let mut arithmetic = false;
    let mut depth = 1usize;
    let mut scanner = subst_scan::SubstScanner::new();
    for (i, c) in chars.by_ref().enumerate() {
        out.push(c);
        if i == 0 && c == '(' {
            arithmetic = true;
        }
        if arithmetic {
            // `<<` and `#` mean nothing special here.
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        } else if scanner.feed(c) == subst_scan::Step::Close {
            break;
        }
    }
}

/// The `expr` of a `$[expr]` whose `$` was just read, and what follows it.
fn dollar_bracket_body<'a>(
    chars: &std::iter::Peekable<std::str::Chars<'a>>,
) -> Option<(String, std::iter::Peekable<std::str::Chars<'a>>)> {
    if chars.clone().next() != Some('[') {
        return None;
    }
    let mut rest = chars.clone();
    rest.next();
    let mut expr = String::new();
    let mut depth = 0usize;
    while let Some(c) = rest.next() {
        match c {
            '[' => depth += 1,
            ']' if depth == 0 => return Some((expr, rest)),
            ']' => depth -= 1,
            _ => {}
        }
        expr.push(c);
    }
    None
}

/// Arithmetic text with every `$[expr]` in it written as `$((expr))`, the
/// only form the evaluators read. Other expansions keep their text: what is
/// inside them is read when they run.
pub(crate) fn dollar_brackets_to_parens(expr: &str) -> std::borrow::Cow<'_, str> {
    if !expr.contains("$[") {
        return expr.into();
    }
    let mut out = String::with_capacity(expr.len() + 8);
    // For each open `[`, whether it is that of a `$[`.
    let mut open = Vec::new();
    let mut at = 0;
    while let Some(c) = expr[at..].chars().next() {
        let mut len = c.len_utf8();
        match c {
            '$' if expr[at..].starts_with("$[") => {
                open.push(true);
                out.push_str("$((");
                at += 2;
                continue;
            }
            '$' | '`' => len = expansion_len(&expr[at..]).max(1),
            '\\' => len += expr[at + 1..].chars().next().map_or(0, char::len_utf8),
            '[' => open.push(false),
            ']' if open.pop() == Some(true) => {
                out.push_str("))");
                at += 1;
                continue;
            }
            _ => {}
        }
        out.push_str(&expr[at..at + len]);
        at += len;
    }
    out.into()
}

/// Byte length of the expansion that `text` starts with (`$x`, `${...}`,
/// `$(...)`, `$((...))`, `$'...'` or a backtick pair); 1 for a lone `$`.
pub(crate) fn expansion_len(text: &str) -> usize {
    let mut chars = text.chars().peekable();
    let mut used = String::new();
    used.extend(chars.next());
    if used == "`" {
        while let Some(c) = chars.next() {
            used.push(c);
            match c {
                '`' => break,
                '\\' => used.extend(chars.next()),
                _ => {}
            }
        }
        return used.len();
    }
    match chars.peek() {
        Some('(') => copy_paren_expansion(&mut chars, &mut used),
        Some('{') => {
            let mut depth = 0usize;
            while let Some(c) = chars.next() {
                used.push(c);
                match c {
                    '\x00' | '\\' => used.extend(chars.next()),
                    '$' if chars.peek() == Some(&'(') => {
                        copy_paren_expansion(&mut chars, &mut used);
                    }
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        Some('\'') => {
            used.extend(chars.next());
            while let Some(c) = chars.next() {
                used.push(c);
                match c {
                    '\'' => break,
                    '\\' => used.extend(chars.next()),
                    _ => {}
                }
            }
        }
        Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
            while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                used.push(c);
            }
        }
        Some('?' | '#' | '@' | '*' | '!' | '$' | '-' | '0'..='9') => used.extend(chars.next()),
        _ => {}
    }
    used.len()
}

pub(crate) fn parameter_subscript_end(value: &str, open: usize) -> Option<usize> {
    let rest = value.get(open..)?.strip_prefix('[')?;
    scan_parameter_subscript(&mut rest.chars(), |_| {}).map(|used| open + 1 + used)
}

/// Text inside `${...}` when bash would reject it with "bad substitution"
/// at expansion time (`${x!}`, `${}`, `${#x:2}`, `${ x}`), else `None`.
///
/// `chars` is positioned just after the `{`. Only the parameter part is
/// checked: a valid name (identifier, digits or one special character, with
/// an optional subscript) must be followed by `}` or an operator. `${!...}`
/// forms and anything involving quote/escape markers are left to the
/// regular parser, so this only ever rejects words bash rejects too.
fn bad_brace_parameter(chars: &std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    const MARKERS: [char; 3] = ['\x00', '\u{1e}', '\u{1f}'];
    let mut it = chars.clone();
    let length_prefix = match it.peek() {
        Some('!') => return None,
        Some('#') => {
            it.next();
            match it.peek() {
                // `${#}`, `${##}`, `${#-}`, ...: length of a special parameter
                // or `$#` itself; leave these to the regular parser.
                Some(c) if c.is_ascii_alphanumeric() || *c == '_' => true,
                // `${#%}`, `${#:}`: an operator without its operand.
                Some(&c @ (':' | '=' | '+' | '%' | '/' | '^' | ',' | '~')) => {
                    it.next();
                    return (it.peek() == Some(&'}')).then(|| format!("#{c}"));
                }
                _ => return None,
            }
        }
        _ => false,
    };
    let bad = match it.peek().copied() {
        None => return None,
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            while it
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                it.next();
            }
            if it.peek() == Some(&'[') {
                it.next();
                scan_parameter_subscript(&mut it, |_| {})?;
            }
            next_is_bad(it.peek().copied(), length_prefix)
        }
        Some(c) if c.is_ascii_digit() => {
            while it.peek().is_some_and(char::is_ascii_digit) {
                it.next();
            }
            next_is_bad(it.peek().copied(), length_prefix)
        }
        Some('@' | '*' | '#' | '?' | '-' | '$' | '!') if !length_prefix => {
            it.next();
            next_is_bad(it.peek().copied(), false)
        }
        Some(c) if MARKERS.contains(&c) => return None,
        Some(_) => true,
    };
    if !bad {
        return None;
    }
    // Find the closing brace to report and skip the whole expansion.
    let mut inner = String::new();
    let mut depth = 0usize;
    for c in chars.clone() {
        // `${#1#'x'}` is bad whatever the quoting after the name.
        if !length_prefix && (MARKERS.contains(&c) || c == '\'' || c == '"' || c == '\\') {
            return None;
        }
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some(inner),
            '}' => depth -= 1,
            _ => {}
        }
        inner.push(c);
    }
    None
}

/// `${...}` text shown for a bad substitution, quote markers dropped.
#[inline(never)]
fn bad_substitution_text(inner: &str) -> String {
    let shown: String = inner
        .chars()
        .filter(|c| !matches!(c, '\x00' | '\u{1e}' | '\u{1f}'))
        .collect();
    format!("${{{shown}}}")
}

/// The operator of `${v@op}`: `text` is everything up to the closing brace.
fn transformation_operator(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let op = chars.next()?;
    (chars.next().is_none() && "QEPAKakuUL".contains(op)).then_some(op)
}

/// `${name@text}`. Anything but one known operator letter is a bad
/// substitution (`${x@PP}`, `${x@P:-b}`), as in bash: skipping the extra text
/// would let `@P` pass checks that look for it (L-ARITH-001).
#[inline(never)]
fn transformation_part(name: String, text: &str) -> WordPart {
    match transformation_operator(text) {
        Some(operator) => WordPart::Transformation { name, operator },
        None => WordPart::BadSubstitution(bad_substitution_text(&format!("{name}@{text}"))),
    }
}

/// One field of `${v:offset:length}`: up to a top-level `:` (when
/// `stop_colon`) or `}`. Nested `$((..))`, `${..}` and a ternary's own `:`
/// (`${s: 0 < 1 ? 2 : 0 : 1}`) stay inside the field.
fn read_slice_field(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    stop_colon: bool,
) -> String {
    let mut field = String::new();
    let mut depth = 0usize;
    let mut ternary = 0usize;
    while let Some(&c) = chars.peek() {
        match c {
            '(' | '{' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '}' if depth == 0 => break,
            '}' => depth -= 1,
            '?' if depth == 0 => ternary += 1,
            ':' if depth == 0 && ternary > 0 => ternary -= 1,
            ':' if depth == 0 && stop_colon => break,
            _ => {}
        }
        field.push(c);
        chars.next();
    }
    field
}

/// `${##pat}`, `${#:-x}`, `${#?x}`: `$#` followed by an operator, not the
/// length of a parameter (`${##}` and `${#?}` alone are lengths).
fn hash_param_with_op(chars: &std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let mut it = chars.clone();
    it.next(); // '#'
    match it.next() {
        Some(':' | '=' | '+' | '%' | '/' | '^' | ',' | '~') => true,
        Some('#' | '-' | '?' | '@') => !matches!(it.next(), Some('}') | None),
        _ => false,
    }
}

/// After the parameter of `${...}`: whether `next` cannot start an operator.
fn next_is_bad(next: Option<char>, length_prefix: bool) -> bool {
    match next {
        None => false,
        Some('\x00' | '\u{1e}' | '\u{1f}') => false,
        Some('}') => false,
        Some(_) if length_prefix => true,
        Some(':' | '-' | '=' | '+' | '?' | '#' | '%' | '/' | '^' | ',' | '~' | '@') => false,
        Some(_) => true,
    }
}

/// Joins the parts of a `=~` operand into the regex bash compiles: quoted
/// text matches itself, the rest is regex syntax (`^a'.'\.b$` matches `a.`
/// then `.b`).
#[derive(Default)]
pub(crate) struct CondRegexText {
    out: String,
    /// Inside a bracket expression bash only removes the quotes: `["a-z"]`
    /// is the range `[a-z]`. This holds where its members begin.
    bracket: Option<usize>,
    /// The `[:`, `[.` or `[=` that is open inside a bracket.
    class: Option<char>,
}

impl CondRegexText {
    /// Text from the script, quoted or regex syntax.
    pub(crate) fn push_source(&mut self, text: &str, quoted: bool) {
        if quoted {
            self.push_quoted(text);
        } else {
            self.push_syntax(text, true);
        }
    }

    /// Text that matches itself.
    pub(crate) fn push_quoted(&mut self, text: &str) {
        for c in text.chars() {
            let escape = match self.bracket {
                Some(_) => matches!(c, '\\' | '[' | ']'),
                None => !(c.is_alphanumeric() || c == '_' || c == ' '),
            };
            if escape {
                self.out.push('\\');
            }
            self.out.push(c);
        }
    }

    /// The value of an unquoted expansion: regex syntax, kept as it is.
    pub(crate) fn push_value(&mut self, text: &str) {
        self.push_syntax(text, false);
    }

    fn push_syntax(&mut self, text: &str, normalize: bool) {
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let Some(start) = self.bracket else {
                self.out.push(c);
                match c {
                    '[' => {
                        self.out.extend(chars.next_if_eq(&'^'));
                        self.bracket = Some(self.out.len());
                    }
                    '\\' => self.out.extend(chars.next()),
                    _ => {}
                }
                continue;
            };
            if let Some(kind) = self.class {
                // `[:space:]` inside a bracket: copy through its `:]`.
                if c == ']' && self.out.ends_with(kind) {
                    self.class = None;
                }
                self.out.push(c);
                continue;
            }
            match c {
                '[' if matches!(chars.peek(), Some(':' | '.' | '=')) => {
                    self.class = chars.peek().copied();
                    self.out.push(c);
                }
                ']' if self.out.len() > start => {
                    self.out.push(c);
                    self.bracket = None;
                }
                // A leading `]` or a bare `[` is a member (`[][{}]`); the
                // regex engine wants both escaped.
                '[' | ']' if normalize => {
                    self.out.push('\\');
                    self.out.push(c);
                }
                _ => self.out.push(c),
            }
        }
    }

    pub(crate) fn finish(self) -> String {
        self.out
    }
}

/// [`unescape_glob_literal`] for the literal text of a `QuotedGlobWord` that
/// is an assigned value. Expansions keep their backslashes, which are data.
pub(crate) fn unescape_glob_parts(parts: &mut [WordPart]) {
    for part in parts {
        if let WordPart::Literal(s) = part {
            *s = unescape_glob_literal(s);
        }
    }
}

/// Undo the lexer's glob escaping of quoted text (`\*` -> `*`, `\\` -> `\`)
/// for contexts that never glob.
pub(crate) fn unescape_glob_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && Lexer::is_glob_escape_char(next)
        {
            out.push(next);
            chars.next();
            continue;
        }
        out.push(ch);
    }
    out
}

/// Split the text of `for ((init; cond; step))` at top-level `;`.
fn split_arith_for_parts(body: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut after = 0usize;
    for (i, c) in body.char_indices() {
        if i < after {
            cur.push(c);
            continue;
        }
        if starts_command(&body[i..]) {
            after = i + expansion_len(&body[i..]);
        }
        match c {
            _ if after > i => {}
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
}

/// Expression text an arithmetic command evaluates: its source with
/// surrounding blanks trimmed and double quotes removed (bash treats
/// `(( ... ))` like `let "..."`).
pub(crate) fn arith_exec_text(raw: &str) -> String {
    let mut rest = raw.trim();
    let mut out = String::with_capacity(rest.len());
    while let Some(at) = rest.find(['"', '$', '`']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(unquoted) = rest.strip_prefix('"') {
            rest = unquoted;
            continue;
        }
        // An expansion keeps its own quotes: `(( $(wc -c <<<"a  b") ))`.
        let (expansion, after) = rest.split_at(expansion_len(rest));
        out.push_str(expansion);
        rest = after;
    }
    out + rest
}

/// Read a backquoted command up to its closing `` ` ``, the opening one was
/// consumed. Returns whether it closed. `\``, `\$`, `\\` and, in `dquote`,
/// `\"` lose their backslash. `\` and a newline are gone, even in `'...'` and
/// comments: bash drops them before it parses the command.
pub(crate) fn read_backtick_body(
    mut chars: impl Iterator<Item = char>,
    dquote: bool,
    out: &mut String,
) -> bool {
    let start = out.len();
    let closed = loop {
        match chars.next() {
            None => break false,
            Some('`') => break true,
            Some('\\') => match chars.next() {
                Some('\n') => {}
                Some(c) if matches!(c, '`' | '$' | '\\') || (dquote && c == '"') => out.push(c),
                c => {
                    out.push('\\');
                    out.extend(c);
                }
            },
            Some(c) => out.push(c),
        }
    };
    // `` `(cmd)` `` must not read as `$((`.
    if out[start..].starts_with('(') {
        out.insert(start, ' ');
    }
    // A `\` at the very end stands for itself.
    let body = &out[start..];
    if (body.len() - body.trim_end_matches('\\').len()) % 2 == 1 {
        out.push('\\');
    }
    closed
}

/// One `[[ ]]` token for [`check_conditional`]: a word (with its text when
/// it is a bare unquoted word that may act as an operator) or an operator
/// token the lexer split off (`&&`, `||`, `(`, `)`, `<`, `>`, other).
enum CondTok {
    Word(Option<String>),
    Op(&'static str),
}

/// bash's `[[ ]]` grammar (parse.y `cond_expr`), checked at parse time so
/// `[[ a $op b ]]`, `[[ -z ]]` or `[[ '(' x ]]` are syntax errors (status
/// 2) as in bash, not runtime tests. Evaluation still runs on the words.
fn check_conditional(toks: &[CondTok]) -> std::result::Result<(), String> {
    let mut pos = 0;
    cond_or(toks, &mut pos, 0)?;
    if pos < toks.len() {
        return Err(format!(
            "syntax error in conditional expression: unexpected token `{}'",
            cond_shown(toks.get(pos))
        ));
    }
    Ok(())
}

const COND_UNARY: &[&str] = &[
    "-a", "-b", "-c", "-d", "-e", "-f", "-g", "-h", "-k", "-n", "-o", "-p", "-r", "-s", "-t", "-u",
    "-v", "-w", "-x", "-z", "-G", "-L", "-N", "-O", "-R", "-S",
];
const COND_BINARY: &[&str] = &[
    "=", "==", "!=", "=~", "-nt", "-ot", "-ef", "-eq", "-ne", "-lt", "-le", "-gt", "-ge",
];
/// THREAT[TM-DOS-044]: bound recursion on `(((...` / `! ! ! ...`.
const COND_MAX_DEPTH: usize = 256;

fn cond_shown(tok: Option<&CondTok>) -> String {
    match tok {
        None => "]]".to_string(),
        Some(CondTok::Op(op)) => op.to_string(),
        Some(CondTok::Word(Some(text))) => text.clone(),
        Some(CondTok::Word(None)) => "word".to_string(),
    }
}

fn cond_word_text(tok: Option<&CondTok>) -> Option<&str> {
    match tok {
        Some(CondTok::Word(Some(text))) => Some(text),
        _ => None,
    }
}

fn cond_or(t: &[CondTok], pos: &mut usize, depth: usize) -> std::result::Result<(), String> {
    if depth > COND_MAX_DEPTH {
        return Err("conditional expression nested too deeply".to_string());
    }
    cond_and(t, pos, depth)?;
    while matches!(t.get(*pos), Some(CondTok::Op("||"))) {
        *pos += 1;
        cond_and(t, pos, depth)?;
    }
    Ok(())
}

fn cond_and(t: &[CondTok], pos: &mut usize, depth: usize) -> std::result::Result<(), String> {
    cond_term(t, pos, depth)?;
    while matches!(t.get(*pos), Some(CondTok::Op("&&"))) {
        *pos += 1;
        cond_term(t, pos, depth)?;
    }
    Ok(())
}

fn cond_term(t: &[CondTok], pos: &mut usize, depth: usize) -> std::result::Result<(), String> {
    if depth > COND_MAX_DEPTH {
        return Err("conditional expression nested too deeply".to_string());
    }
    match t.get(*pos) {
        None => Err("syntax error in conditional expression".to_string()),
        Some(CondTok::Op("(")) => {
            *pos += 1;
            if matches!(t.get(*pos), Some(CondTok::Op(")"))) {
                return Err("unexpected token `)' in conditional command".to_string());
            }
            cond_or(t, pos, depth + 1)?;
            if !matches!(t.get(*pos), Some(CondTok::Op(")"))) {
                return Err(format!(
                    "unexpected token `{}', expected `)'",
                    cond_shown(t.get(*pos))
                ));
            }
            *pos += 1;
            Ok(())
        }
        Some(CondTok::Word(_)) if cond_word_text(t.get(*pos)) == Some("!") => {
            *pos += 1;
            cond_term(t, pos, depth + 1)
        }
        Some(CondTok::Word(_)) => {
            let first = cond_word_text(t.get(*pos));
            *pos += 1;
            if first.is_some_and(|w| COND_UNARY.contains(&w)) {
                if !matches!(t.get(*pos), Some(CondTok::Word(_))) {
                    return Err(format!(
                        "unexpected argument `{}' to conditional unary operator",
                        cond_shown(t.get(*pos))
                    ));
                }
                *pos += 1;
                return Ok(());
            }
            let binary = match t.get(*pos) {
                Some(CondTok::Op("<" | ">")) => true,
                Some(CondTok::Word(Some(op))) => COND_BINARY.contains(&op.as_str()),
                None | Some(CondTok::Op("&&" | "||" | ")")) => return Ok(()),
                _ => false,
            };
            if !binary {
                return Err("conditional binary operator expected".to_string());
            }
            *pos += 1;
            if !matches!(t.get(*pos), Some(CondTok::Word(_))) {
                return Err(format!(
                    "unexpected argument `{}' to conditional binary operator",
                    cond_shown(t.get(*pos))
                ));
            }
            *pos += 1;
            Ok(())
        }
        Some(CondTok::Op(op)) => Err(format!("unexpected token `{op}' in conditional command")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// THREAT[TM-DOS-165]: 326 bytes of these took 3 s, 519 took 2 GB: each
    /// level read a longer text than the one around it.
    #[test]
    fn nested_extglob_groups_parse_in_time() {
        for (open, close) in [
            ("@(\u{1e}@($(!(.$(", "))))))"),
            ("@(>( $(@($(", ")))))"),
            ("!($(@($()>($(", "))))))"),
            ("2@($(@(2$(@+", "))))"),
        ] {
            for tail in ["", "\"${\\)(,\t}}}}"] {
                let script = open.repeat(24) + tail + &close.repeat(24);
                let start = Instant::now();
                let _ = std::thread::Builder::new()
                    .stack_size(16 << 20)
                    .spawn(move || Parser::new(&script).parse().is_ok())
                    .unwrap()
                    .join()
                    .unwrap();
                assert!(start.elapsed().as_secs() < 3, "{open:?} {tail:?}");
            }
        }
    }

    #[test]
    fn parameter_subscript_consumption_preserves_escaped_and_quoted_brackets() {
        for (source, expected) in [
            (r"${items[left\]right]}", r"left\]right"),
            (r#"${items["left]right"]}"#, "left]right"),
            (r"${items['left]right']}", "left]right"),
            (r"${items[nested[0]]}", "nested[0]"),
            (r"${items[${key}]}", "${key}"),
        ] {
            let parsed = Parser::parse_word_string(source);
            assert!(
                matches!(
                    parsed.parts.as_slice(),
                    [WordPart::ArrayAccess { name, index }]
                        if name == "items" && index == expected
                ),
                "unexpected parts for {source}: {:?}",
                parsed.parts
            );
        }
    }

    #[test]
    fn parameter_subscript_consumption_keeps_explicit_operator_after_reference() {
        let parsed = Parser::parse_word_string(r"${items[left\]right]:-fallback}");
        assert!(matches!(
            parsed.parts.as_slice(),
            [WordPart::ParameterExpansion {
                name,
                operator: ParameterOp::UseDefault,
                operand,
                colon_variant: true,
            }] if name == r"items[left\]right]" && operand == "fallback"
        ));
    }

    #[test]
    fn parameter_subscript_consumption_admits_exact_reference_only() {
        for value in [
            r"items[left\]right]",
            r#"items["left]right"]"#,
            r#"items["left\"]right"]"#,
            "items[nested[0]]",
            "items[${key}]",
            "items[caf\u{e9}]",
        ] {
            assert_eq!(
                parameter_subscript_end(value, 5),
                Some(value.len()),
                "{value}"
            );
        }
        for value in ["items[0]:-fallback", "items[0][1]"] {
            assert_ne!(
                parameter_subscript_end(value, 5),
                Some(value.len()),
                "{value}"
            );
        }
        for value in [r"items[left\]", "items['left]", "items[${key]"] {
            assert_eq!(parameter_subscript_end(value, 5), None, "{value}");
        }
    }

    #[test]
    fn indirect_reparse_admission_inherits_depth_and_request_failures() {
        use crate::limits::{ExecutionBudget, ExecutionLimits};
        use std::sync::atomic::AtomicBool;

        let budget = || {
            ExecutionBudget::new(
                &ExecutionLimits::default(),
                Arc::new(AtomicBool::new(false)),
            )
        };
        let input = "$(printf ok)";
        assert!(Parser::parse_indirect_word(input, 1, 100, 0, budget()).is_ok());
        let error = Parser::parse_indirect_word(input, 1, 100, 1, budget()).unwrap_err();
        assert!(
            error.to_string().contains("AST nesting too deep"),
            "{error}"
        );

        let empty_work = ExecutionBudget::new(
            &ExecutionLimits::default().max_work_units(0),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(matches!(
            Parser::parse_indirect_word("${items[0]}", 1, 100, 0, empty_work),
            Err(Error::ResourceLimit(_))
        ));
        let cancelled =
            ExecutionBudget::new(&ExecutionLimits::default(), Arc::new(AtomicBool::new(true)));
        assert!(matches!(
            Parser::parse_indirect_word("${items[0]}", 1, 100, 0, cancelled),
            Err(Error::Cancelled)
        ));

        let text = "${items[0]}";
        let shared = ExecutionBudget::new(
            &ExecutionLimits::default().max_work_units(text.len() as u64),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(Parser::parse_indirect_word(text, 1, 100, 0, shared.clone()).is_ok());
        assert!(matches!(
            Parser::parse_indirect_word(text, 1, 100, 0, shared),
            Err(Error::ResourceLimit(_))
        ));
    }

    #[test]
    fn test_parse_simple_command() {
        let parser = Parser::new("echo hello");
        let script = parser.parse().unwrap();

        assert_eq!(script.commands.len(), 1);

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.name.to_string(), "echo");
            assert_eq!(cmd.args.len(), 1);
            assert_eq!(cmd.args[0].to_string(), "hello");
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_timeout_exceeded() {
        let parser =
            Parser::with_limits_and_timeout("echo hello", 100, 100_000, Some(Duration::ZERO));
        let err = parser.parse().expect_err("expected parser timeout");
        assert!(matches!(
            err,
            Error::ResourceLimit(LimitExceeded::ParserTimeout(timeout)) if timeout == Duration::ZERO
        ));
    }

    #[test]
    fn test_parse_multiple_args() {
        let parser = Parser::new("echo hello world");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.name.to_string(), "echo");
            assert_eq!(cmd.args.len(), 2);
            assert_eq!(cmd.args[0].to_string(), "hello");
            assert_eq!(cmd.args[1].to_string(), "world");
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_variable() {
        let parser = Parser::new("echo $HOME");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.args.len(), 1);
            assert_eq!(cmd.args[0].parts.len(), 1);
            assert!(matches!(&cmd.args[0].parts[0], WordPart::Variable(v) if v == "HOME"));
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_pipeline() {
        let parser = Parser::new("echo hello | cat");
        let script = parser.parse().unwrap();

        assert_eq!(script.commands.len(), 1);
        assert!(matches!(&script.commands[0], Command::Pipeline(_)));

        if let Command::Pipeline(pipeline) = &script.commands[0] {
            assert_eq!(pipeline.commands.len(), 2);
        }
    }

    #[test]
    fn test_parse_redirect_out() {
        let parser = Parser::new("echo hello > /tmp/out");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.redirects.len(), 1);
            assert_eq!(cmd.redirects[0].kind, RedirectKind::Output);
            assert_eq!(cmd.redirects[0].target.to_string(), "/tmp/out");
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_redirect_append() {
        let parser = Parser::new("echo hello >> /tmp/out");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.redirects.len(), 1);
            assert_eq!(cmd.redirects[0].kind, RedirectKind::Append);
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_redirect_in() {
        let parser = Parser::new("cat < /tmp/in");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.redirects.len(), 1);
            assert_eq!(cmd.redirects[0].kind, RedirectKind::Input);
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_parse_command_list_and() {
        let parser = Parser::new("true && echo success");
        let script = parser.parse().unwrap();

        assert!(matches!(&script.commands[0], Command::List(_)));
    }

    #[test]
    fn test_parse_command_list_or() {
        let parser = Parser::new("false || echo fallback");
        let script = parser.parse().unwrap();

        assert!(matches!(&script.commands[0], Command::List(_)));
    }

    #[test]
    fn test_heredoc_pipe() {
        let parser = Parser::new("cat <<EOF | sort\nc\na\nb\nEOF\n");
        let script = parser.parse().unwrap();
        assert!(
            matches!(&script.commands[0], Command::Pipeline(_)),
            "heredoc with pipe should parse as Pipeline"
        );
    }

    #[test]
    fn test_heredoc_multiple_on_line() {
        let input = "while cat <<E1 && cat <<E2; do cat <<E3; break; done\n1\nE1\n2\nE2\n3\nE3\n";
        let parser = Parser::new(input);
        let script = parser.parse().unwrap();
        assert_eq!(script.commands.len(), 1);
        if let Command::Compound(comp, _) = &script.commands[0] {
            if let CompoundCommand::While(w) = comp {
                assert!(
                    !w.condition.is_empty(),
                    "while condition should be non-empty"
                );
                assert!(!w.body.is_empty(), "while body should be non-empty");
            } else {
                panic!("expected While compound command");
            }
        } else {
            panic!("expected Compound command");
        }
    }

    #[test]
    fn test_empty_function_body_rejected() {
        let parser = Parser::new("f() { }");
        assert!(
            parser.parse().is_err(),
            "empty function body should be rejected"
        );
    }

    #[test]
    fn test_empty_while_body_rejected() {
        let parser = Parser::new("while true; do\ndone");
        assert!(
            parser.parse().is_err(),
            "empty while body should be rejected"
        );
    }

    #[test]
    fn test_empty_for_body_rejected() {
        let parser = Parser::new("for i in 1 2 3; do\ndone");
        assert!(parser.parse().is_err(), "empty for body should be rejected");
    }

    #[test]
    fn test_empty_if_then_rejected() {
        let parser = Parser::new("if true; then\nfi");
        assert!(
            parser.parse().is_err(),
            "empty then clause should be rejected"
        );
    }

    #[test]
    fn test_empty_else_rejected() {
        let parser = Parser::new("if false; then echo yes; else\nfi");
        assert!(
            parser.parse().is_err(),
            "empty else clause should be rejected"
        );
    }

    #[test]
    fn test_unterminated_single_quote_rejected() {
        let parser = Parser::new("echo 'unterminated");
        assert!(
            parser.parse().is_err(),
            "unterminated single quote should be rejected"
        );
    }

    #[test]
    fn test_unterminated_double_quote_rejected() {
        let parser = Parser::new("echo \"unterminated");
        assert!(
            parser.parse().is_err(),
            "unterminated double quote should be rejected"
        );
    }

    #[test]
    fn test_leading_pipe_rejected() {
        let parser = Parser::new("| cat");
        assert!(parser.parse().is_err(), "leading | should be rejected");
    }

    #[test]
    fn test_leading_and_rejected() {
        let parser = Parser::new("&& echo hi");
        assert!(parser.parse().is_err(), "leading && should be rejected");
    }

    #[test]
    fn test_leading_or_rejected() {
        let parser = Parser::new("|| echo hi");
        assert!(parser.parse().is_err(), "leading || should be rejected");
    }

    #[test]
    fn test_nonempty_function_body_accepted() {
        let parser = Parser::new("f() { echo hi; }");
        assert!(
            parser.parse().is_ok(),
            "non-empty function body should be accepted"
        );
    }

    #[test]
    fn test_nonempty_while_body_accepted() {
        let parser = Parser::new("while true; do echo hi; done");
        assert!(
            parser.parse().is_ok(),
            "non-empty while body should be accepted"
        );
    }

    /// Issue #600: Subscript reader must handle nested ${...} containing brackets.
    #[test]
    fn test_nested_expansion_in_array_subscript() {
        // ${arr[$RANDOM % ${#arr[@]}]} must parse without error.
        // The subscript contains ${#arr[@]} which has its own [ and ].
        let parser = Parser::new("echo ${arr[$RANDOM % ${#arr[@]}]}");
        let script = parser.parse().unwrap();
        assert_eq!(script.commands.len(), 1);
        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.name.to_string(), "echo");
            assert_eq!(cmd.args.len(), 1);
            // The arg should contain an ArrayAccess with the full nested index
            let arg = &cmd.args[0];
            let has_array_access = arg.parts.iter().any(|p| {
                matches!(
                    p,
                    WordPart::ArrayAccess { name, index }
                    if name == "arr" && index.contains("${#arr[@]}")
                )
            });
            assert!(
                has_array_access,
                "expected ArrayAccess with nested index, got: {:?}",
                arg.parts
            );
        } else {
            panic!("expected simple command");
        }
    }

    /// Assignment with nested subscript must parse (previously caused fuel exhaustion).
    #[test]
    fn test_assignment_nested_subscript_parses() {
        let parser = Parser::new("x=${arr[$RANDOM % ${#arr[@]}]}");
        assert!(
            parser.parse().is_ok(),
            "assignment with nested subscript should parse"
        );
    }

    #[test]
    fn test_ansi_c_quoted_dollar_is_literal_and_quoted() {
        let parser = Parser::new("echo $'$(printf pwned)'");
        let script = parser.parse().unwrap();
        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.args.len(), 1);
            let arg = &cmd.args[0];
            assert!(arg.quoted, "ANSI-C quoted argument must be quoted");
            assert!(
                arg.parts
                    .iter()
                    .all(|part| matches!(part, WordPart::Literal(_))),
                "ANSI-C quoted argument must remain literal, got {:?}",
                arg.parts
            );
            assert_eq!(arg.to_string(), "$(printf pwned)");
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_ansi_c_quoted_nul_before_dollar_stays_literal() {
        for input in [
            "echo $'\\0$(printf pwned)'",
            "echo $'\\x00$(printf pwned)'",
            "echo $'\\u0000${SECRET}'",
            "echo $'\\U00000000${SECRET}'",
        ] {
            let parser = Parser::new(input);
            let script = parser.parse().unwrap();
            if let Command::Simple(cmd) = &script.commands[0] {
                assert_eq!(cmd.args.len(), 1);
                let arg = &cmd.args[0];
                assert!(arg.quoted, "ANSI-C quoted argument must be quoted: {input}");
                assert!(
                    arg.parts
                        .iter()
                        .all(|part| matches!(part, WordPart::Literal(_))),
                    "ANSI-C quoted NUL must not expose expansions for {input}: {:?}",
                    arg.parts
                );
                // bash strings end at a NUL: nothing after it survives.
                assert!(
                    arg.to_string().is_empty(),
                    "decoded ANSI-C NUL should end the string for {input}"
                );
            } else {
                panic!("expected simple command");
            }
        }
    }

    #[test]
    fn test_single_quoted_segment_concatenation_stays_literal() {
        let parser = Parser::new("echo foo'$(id)'");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.args.len(), 1);
            assert_eq!(cmd.args[0].to_string(), "foo$(id)");
            assert!(
                cmd.args[0]
                    .parts
                    .iter()
                    .all(|p| matches!(p, WordPart::Literal(_))),
                "single-quoted segment should not produce expansions: {:?}",
                cmd.args[0].parts
            );
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_locale_quote_marks_word_as_quoted_without_expansion() {
        let parser = Parser::new("echo $\"*.txt\"");
        let script = parser.parse().unwrap();
        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.args.len(), 1);
            assert!(
                cmd.args[0].quoted,
                "locale-quoted argument must be marked quoted"
            );
            assert_eq!(cmd.args[0].to_string(), "*.txt");
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_case_literal_pattern_escaped_dollar_continuation_stays_literal() {
        let parser =
            Parser::new(r#"case "xy" in 'x'"\$(echo y)") echo MATCH ;; *) echo NOMATCH ;; esac"#);
        let script = parser.parse().unwrap();

        let case = match &script.commands[0] {
            Command::Compound(CompoundCommand::Case(case), _) => case,
            other => panic!("expected case command, got: {other:?}"),
        };
        let pattern = &case.cases[0].patterns[0];
        assert_eq!(pattern.to_string(), r#"x$(echo y)"#);
        assert!(
            pattern
                .parts
                .iter()
                .all(|part| matches!(part, WordPart::Literal(_))),
            "escaped dollar in literal case pattern must not parse as expansion: {:?}",
            pattern.parts
        );
    }

    #[test]
    fn test_single_quoted_assignment_value_stays_literal() {
        let parser = Parser::new("VAR='$(id)'");
        let script = parser.parse().unwrap();

        if let Command::Simple(cmd) = &script.commands[0] {
            assert_eq!(cmd.assignments.len(), 1);
            assert_eq!(cmd.assignments[0].name, "VAR");
            match &cmd.assignments[0].value {
                AssignmentValue::Scalar(word) => {
                    assert_eq!(word.to_string(), "$(id)");
                    assert!(
                        word.parts.iter().all(|p| matches!(p, WordPart::Literal(_))),
                        "single-quoted assignment should remain literal: {:?}",
                        word.parts
                    );
                }
                AssignmentValue::Array(_) => panic!("expected scalar assignment"),
            }
        } else {
            panic!("expected simple command");
        }
    }

    #[test]
    fn test_assignment_with_plus_equal_in_value_parses_as_assignment() {
        let parser = Parser::new("VAR=a+=b");
        let script = parser.parse().expect("script should parse");
        let cmd = match &script.commands[0] {
            Command::Simple(cmd) => cmd,
            other => panic!("expected simple command, got: {other:?}"),
        };
        assert_eq!(cmd.assignments.len(), 1);
        assert_eq!(cmd.assignments[0].name, "VAR");
        assert!(!cmd.assignments[0].append);
        match &cmd.assignments[0].value {
            AssignmentValue::Scalar(word) => assert_eq!(word.to_string(), "a+=b"),
            AssignmentValue::Array(_) => panic!("expected scalar assignment"),
        }
    }

    #[test]
    fn test_array_append_assignment_with_equal_in_subscript_parses_as_assignment() {
        let parser = Parser::new("arr[i=0]+=x");
        let script = parser.parse().expect("script should parse");
        let cmd = match &script.commands[0] {
            Command::Simple(cmd) => cmd,
            other => panic!("expected simple command, got: {other:?}"),
        };
        assert_eq!(cmd.assignments.len(), 1);
        assert_eq!(cmd.assignments[0].name, "arr");
        assert_eq!(cmd.assignments[0].index.as_deref(), Some("i=0"));
        assert!(cmd.assignments[0].append);
        match &cmd.assignments[0].value {
            AssignmentValue::Scalar(word) => assert_eq!(word.to_string(), "x"),
            AssignmentValue::Array(_) => panic!("expected scalar assignment"),
        }
    }

    #[test]
    fn test_assoc_append_assignment_with_equal_in_subscript_parses_as_assignment() {
        let parser = Parser::new("assoc[key=value]+=x");
        let script = parser.parse().expect("script should parse");
        let cmd = match &script.commands[0] {
            Command::Simple(cmd) => cmd,
            other => panic!("expected simple command, got: {other:?}"),
        };
        assert_eq!(cmd.assignments.len(), 1);
        assert_eq!(cmd.assignments[0].name, "assoc");
        assert_eq!(cmd.assignments[0].index.as_deref(), Some("key=value"));
        assert!(cmd.assignments[0].append);
        match &cmd.assignments[0].value {
            AssignmentValue::Scalar(word) => assert_eq!(word.to_string(), "x"),
            AssignmentValue::Array(_) => panic!("expected scalar assignment"),
        }
    }

    fn nested_command_substitution(levels: usize) -> String {
        let mut script = String::from("echo ok");
        for _ in 0..levels {
            script = format!("echo $({script})");
        }
        script
    }

    #[test]
    fn nested_command_substitution_consumes_ast_depth() {
        let script = nested_command_substitution(4);
        let err = Parser::with_limits(&script, 3, 10_000)
            .parse()
            .expect_err("substitution parsers must share AST depth");
        assert!(err.to_string().contains("AST nesting too deep"));
    }

    #[test]
    fn nested_command_substitution_parser_is_stack_safe() {
        let script = nested_command_substitution(50);
        Parser::new(&script)
            .parse()
            .expect("depth 50 remains within the hard AST limit");
    }

    #[test]
    fn nested_command_substitution_hard_cap_is_stack_safe() {
        let script = nested_command_substitution(120);
        let err = Parser::with_limits(&script, usize::MAX, 100_000)
            .parse()
            .expect_err("the hard AST cap also covers substitution parsers");
        assert!(err.to_string().contains("AST nesting too deep"));
    }

    #[test]
    fn nested_command_substitution_depth_boundary() {
        let valid = nested_command_substitution(3);
        Parser::with_limits(&valid, 3, 10_000).parse().unwrap();
        let mixed = "if true; then echo $(echo $(echo ok)); fi";
        Parser::with_limits(mixed, 3, 10_000).parse().unwrap();
        let err = Parser::with_limits(mixed, 2, 10_000).parse().unwrap_err();
        assert!(err.to_string().contains("AST nesting too deep"));
    }

    #[test]
    fn nested_command_substitution_hard_cap_in_other_grammar_positions() {
        for template in [
            "echo $(true; BODY)",
            "echo $(true | BODY)",
            "x=$(BODY)",
            "echo $(>out BODY)",
            "a=($(BODY))",
            "declare a=($(BODY))",
            "echo $(echo ${v:-x}; BODY)",
        ] {
            let mut script = String::from("echo ok");
            for _ in 0..120 {
                script = template.replace("BODY", &script);
            }
            let err = Parser::with_limits(&script, usize::MAX, 100_000)
                .parse()
                .unwrap_err();
            assert!(
                err.to_string().contains("AST nesting too deep"),
                "{template}: {err}"
            );
        }
    }

    #[test]
    fn nested_command_substitution_preserves_timeout_origin() {
        let mut parent =
            Parser::with_limits_and_timeout("echo ok", 10, 1000, Some(Duration::from_millis(1)));
        parent.started_at = Instant::now() - Duration::from_secs(1);
        let mut child = parent.nested_parser("echo ok", 1).unwrap();
        assert!(matches!(
            child.parse_inner(),
            Err(Error::ResourceLimit(LimitExceeded::ParserTimeout(_)))
        ));
    }

    fn nested_process_substitution(levels: usize) -> String {
        let mut script = String::from("cat ");
        for _ in 0..levels {
            script.push_str("<(cat ");
        }
        script.push_str("echo x");
        for _ in 0..levels {
            script.push_str("; )");
        }
        script
    }

    #[test]
    fn test_nested_process_substitution_within_budget_parses() {
        let script = nested_process_substitution(3);
        let parser = Parser::with_limits(&script, 8, 1_000);
        parser
            .parse()
            .expect("nested process substitution within budget should parse");
    }

    #[test]
    fn test_nested_process_substitution_consumes_depth_budget() {
        let script = nested_process_substitution(5);
        let parser = Parser::with_limits(&script, 4, 10_000);
        let err = parser
            .parse()
            .expect_err("nested process substitution must not bypass AST depth");
        assert!(
            err.to_string().contains("AST nesting too deep"),
            "expected AST depth error, got: {err}"
        );
    }

    #[test]
    fn test_nested_process_substitution_consumes_fuel_budget() {
        let script = nested_process_substitution(8);
        let parser = Parser::with_limits(&script, 100, 8);
        let err = parser
            .parse()
            .expect_err("nested process substitution must not get fresh parser fuel");
        assert!(
            err.to_string().contains("parser fuel exhausted"),
            "expected parser fuel error, got: {err}"
        );
    }

    #[test]
    fn test_process_substitution_whitespace_body_consumes_fuel_budget() {
        let script = format!("cat <({}echo x)", " ".repeat(256));
        let parser = Parser::with_limits(&script, 100, 200);
        let err = parser
            .parse()
            .expect_err("process substitution body scanning must consume parser fuel");
        assert!(
            err.to_string().contains("parser fuel exhausted"),
            "expected parser fuel error, got: {err}"
        );
    }

    #[test]
    fn test_nested_coproc_respects_ast_depth_limit() {
        let parser = Parser::with_limits("coproc coproc echo x", 1, usize::MAX);
        let err = parser.parse().unwrap_err();
        assert!(
            err.to_string().contains("AST nesting too deep"),
            "expected controlled AST depth error, got: {err}"
        );
    }

    #[test]
    fn test_nested_coproc_consumes_parser_fuel() {
        let parser = Parser::with_limits("coproc coproc echo x", 100, 3);
        let err = parser.parse().unwrap_err();
        assert!(
            err.to_string().contains("parser fuel exhausted"),
            "expected controlled parser fuel error, got: {err}"
        );
    }

    #[test]
    fn test_chained_heredoc_reinjection_consumes_parser_fuel() {
        let script = ": <<E && : <<E && : <<E\nE\nE\nE\n";
        let err = Parser::with_fuel(script, 12).parse().unwrap_err();
        assert!(
            err.to_string().contains("parser fuel exhausted"),
            "expected heredoc rest-of-line reinjection to consume parser fuel, got: {err}"
        );
    }

    #[test]
    fn test_array_subscript_single_double_quote_character_does_not_panic() {
        let parser = Parser::new(r#"echo "${arr[\"]}""#);
        let result = parser.parse();

        assert!(
            result.is_ok(),
            "single-character quoted subscript should not panic: {result:?}"
        );
    }

    #[test]
    fn test_double_quoted_param_expansion_obeys_parser_depth_limit() {
        let parser = Parser::with_limits(r#"echo "${a:-${b:-${c}}}""#, 2, usize::MAX);
        let err = parser
            .parse()
            .expect_err("nested parameter expansion should be rejected");

        assert!(
            err.to_string()
                .contains("parameter expansion nesting too deep"),
            "expected parameter expansion depth error, got: {err}"
        );
    }

    #[test]
    fn test_top_level_reserved_word_errors_immediately() {
        let parser = Parser::with_fuel("fi", usize::MAX);
        let err = parser.parse().unwrap_err();
        assert!(
            err.to_string().contains("unexpected token"),
            "expected immediate syntax error, got: {err}"
        );
    }
}
