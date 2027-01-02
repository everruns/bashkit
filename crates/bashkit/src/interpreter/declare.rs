//! Declaration builtins: `declare`/`typeset`, `local`, `export`, `readonly`.
//!
//! Important decisions:
//! - Indexed compound assignments retain budgeted values until all expansion
//!   finishes; duplicate subscripts must not bypass intermediate-memory limits.
//! - One engine serves all four builtins (bash shares `declare_internal`):
//!   each builtin only restricts its option letters and fixes an attribute
//!   (`export` adds `-x`, `readonly` adds `-r`, `local` makes the name local).
//! - Compound values arrive unexpanded. The parser turns `name=(...)` in an
//!   argument into a `WordPart::CompoundAssignment`; argument expansion
//!   replaces it with a placeholder (`COMPOUND_MARK`) and parks the element
//!   words in `pending_compound_args`, which the engine takes. A quoted
//!   `'(...)'` value is a plain string unless `-a`/`-A` asks for an array,
//!   as in bash.
//! - Listing (`declare -p`, `export -p`, plain `declare`) formats values the
//!   way bash does: `"..."` with `\" \\ \$ \``` escaped, or `$'...'` when the
//!   value holds control characters; associative arrays in bash's hash order.

use super::*;
use crate::limits::BudgetedVec;
use crate::shared_sort::SharedSort as _;

/// Marks the placeholder that stands for a compound argument (`a=(...)`).
/// A script's own operand may start with this character too: such a value is
/// parked beside the compound ones (see [`ParkedOperand`]), so a value that
/// looks like a placeholder always is one.
pub(super) const COMPOUND_MARK: char = '\u{F8FF}';

/// What a placeholder operand stands for.
#[derive(Clone)]
pub(super) enum ParkedOperand {
    /// The element words of `a=(...)`.
    Compound(Vec<Word>),
    /// A plain value that starts with [`COMPOUND_MARK`] itself.
    Plain(String),
}

/// The index a placeholder value (`<mark>N<mark>`) names.
fn parked_index(value: &str) -> Option<usize> {
    value
        .strip_prefix(COMPOUND_MARK)?
        .strip_suffix(COMPOUND_MARK)?
        .parse()
        .ok()
}

/// Replace a real value that starts with [`COMPOUND_MARK`] by a placeholder.
pub(super) fn park_marked_values(args: &mut [String], parked: &mut Vec<ParkedOperand>) {
    for arg in args {
        if let Some(eq) = operand_eq_pos(arg)
            && arg[eq + 1..].starts_with(COMPOUND_MARK)
        {
            let value = arg.split_off(eq + 1);
            arg.push_str(&format!("{COMPOUND_MARK}{}{COMPOUND_MARK}", parked.len()));
            parked.push(ParkedOperand::Plain(value));
        }
    }
}

/// The `name=` or `name+=` and the element words of a compound placeholder.
pub(super) fn compound_operand<'a>(
    arg: &'a str,
    parked: &'a [ParkedOperand],
) -> Option<(&'a str, &'a [Word])> {
    let eq = operand_eq_pos(arg)?;
    match parked.get(parked_index(&arg[eq + 1..])?)? {
        ParkedOperand::Compound(words) => Some((&arg[..=eq], words)),
        ParkedOperand::Plain(_) => None,
    }
}

/// The operand as the script wrote it, when its value was parked as plain.
pub(super) fn unpark_plain(arg: &str, parked: &[ParkedOperand]) -> Option<String> {
    let eq = operand_eq_pos(arg)?;
    match parked.get(parked_index(&arg[eq + 1..])?)? {
        ParkedOperand::Plain(value) => Some(format!("{}{value}", &arg[..=eq])),
        ParkedOperand::Compound(_) => None,
    }
}

/// Which builtin is running the declaration engine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DeclKind {
    Declare,
    Local,
    Export,
    Readonly,
}

impl DeclKind {
    fn allowed_options(self) -> &'static str {
        match self {
            DeclKind::Declare | DeclKind::Local => "aAfFgiIlnprtux",
            DeclKind::Export => "fnp",
            DeclKind::Readonly => "aAfp",
        }
    }

    fn usage(self, cmd: &str) -> String {
        match self {
            DeclKind::Declare => format!(
                "{cmd}: usage: {cmd} [-aAfFgiIlnrtux] [name[=value] ...] or {cmd} -p [-aAfFilnrtux] [name ...]\n"
            ),
            DeclKind::Local => "local: usage: local [option] name[=value] ...\n".to_string(),
            DeclKind::Export => {
                "export: usage: export [-fn] [name[=value] ...] or export -p\n".to_string()
            }
            DeclKind::Readonly => {
                "readonly: usage: readonly [-aAf] [name[=value] ...] or readonly -p\n".to_string()
            }
        }
    }
}

/// Attribute letters given with `-` (set) or `+` (clear).
#[derive(Default, Clone, Copy)]
struct AttrFlags {
    indexed: bool,
    assoc: bool,
    integer: bool,
    nameref: bool,
    readonly: bool,
    export: bool,
    lower: bool,
    upper: bool,
}

impl AttrFlags {
    fn any(&self) -> bool {
        self.indexed
            || self.assoc
            || self.integer
            || self.nameref
            || self.readonly
            || self.export
            || self.lower
            || self.upper
    }
}

#[derive(Default)]
struct DeclOpts {
    on: AttrFlags,
    off: AttrFlags,
    print: bool,
    functions: bool,
    function_names: bool,
    global: bool,
}

/// The value side of one `name=value` operand.
enum DeclValue {
    Str(String),
    Compound(Vec<Word>),
}

/// Kind of the live binding of a (nameref-resolved) name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum VarKind {
    Scalar,
    Indexed,
    Assoc,
    Unset,
}

/// Where `var_attrs` holds the attributes of the function `name`. No variable
/// has such a name, and subshells, snapshots and restores carry the entry like
/// any other, so a readonly function stays one there.
pub(super) fn function_attrs_key(name: &str) -> String {
    format!("{name}()")
}

/// Is `s` usable as a nameref target: a name or `name[subscript]`.
pub(super) fn valid_nameref_target(s: &str) -> bool {
    match s.find('[') {
        Some(b) => is_valid_var_name(&s[..b]) && s.ends_with(']') && s.len() > b + 2,
        None => is_valid_var_name(s),
    }
}

/// Position of the `=` that ends an assignment operand's name, skipping
/// `=` inside a `[subscript]`.
fn operand_eq_pos(arg: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in arg.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '=' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// Does `s` need `$'...'` quoting (it holds control characters)?
pub(super) fn ansic_should_quote(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

/// Quote `s` as `$'...'` the way bash's `ansic_quote` does.
pub(super) fn ansic_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 3);
    out.push_str("$'");
    for c in s.chars() {
        match c {
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x1b' => out.push_str("\\E"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            c if c.is_control() => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("\\{b:03o}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Double-quote `s`, escaping `"`, `\`, `$` and `` ` `` (bash `sh_double_quote`).
pub(super) fn double_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Quote a value for `declare -p`.
pub(super) fn declare_quote(s: &str) -> String {
    if ansic_should_quote(s) {
        ansic_quote(s)
    } else {
        double_quote(s)
    }
}

/// Bash `sh_contains_shell_metas`.
fn contains_shell_metas(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            ' ' | '\t' | '\n' | '\'' | '"' | '\\' | '|' | '&' | ';' | '(' | ')' | '<' | '>'
            | '!' | '{' | '}' | '*' | '[' | '?' | ']' | '^' | '$' | '`' => return true,
            '~' if i == 0 || matches!(chars[i - 1], '=' | ':') => return true,
            '#' if i == 0 => return true,
            _ => {}
        }
    }
    false
}

/// Quote a value for plain `declare`/`set` listing.
fn set_quote(s: &str) -> String {
    if ansic_should_quote(s) {
        ansic_quote(s)
    } else if contains_shell_metas(s) {
        format!("'{}'", s.replace('\'', "'\\''"))
    } else {
        s.to_string()
    }
}

/// FNV-1 32-bit, the hash bash uses for associative arrays.
fn bash_hash(s: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in s.bytes() {
        h = h.wrapping_mul(16_777_619);
        h ^= u32::from(b);
    }
    h
}

/// Keys of an associative array in the order bash iterates them: by hash
/// bucket (1024 buckets). Keys sharing a bucket are ordered by key, since
/// insertion order is not tracked.
pub(super) fn assoc_keys_bash_order(arr: &HashMap<String, String>) -> Vec<&String> {
    let mut keys: Vec<&String> = arr.keys().collect();
    keys.sort_by(|a, b| {
        (bash_hash(a) & 1023)
            .cmp(&(bash_hash(b) & 1023))
            .then_with(|| b.cmp(a))
    });
    keys
}

/// Format an indexed array body: `([0]="a" [1]="b")`.
fn format_indexed_body(arr: &arrays::IndexedArray) -> String {
    let pairs = indexed_pairs(arr, true);
    let items: Vec<String> = pairs
        .chunks(2)
        .map(|pair| format!("[{}]={}", pair[0], pair[1]))
        .collect();
    format!("({})", items.join(" "))
}

/// Index and value of each element in turn, quoted as `declare -p` does if
/// `quoted`.
pub(super) fn indexed_pairs(arr: &arrays::IndexedArray, quoted: bool) -> Vec<String> {
    let mut idx: Vec<&usize> = arr.keys().collect();
    idx.sort();
    let value = |v: &String| if quoted { declare_quote(v) } else { v.clone() };
    idx.into_iter()
        .flat_map(|i| [i.to_string(), value(&arr[i])])
        .collect()
}

/// [`indexed_pairs`] for an associative array, in bash's order.
pub(super) fn assoc_pairs(arr: &HashMap<String, String>, quoted: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(arr.len() * 2);
    for k in assoc_keys_bash_order(arr) {
        // A bare `@` would read as all elements.
        let quotes_key = quoted && (contains_shell_metas(k) || k.is_empty() || k == "@");
        out.push(if quotes_key {
            double_quote(k)
        } else {
            k.clone()
        });
        let value = &arr[k];
        out.push(if quoted {
            declare_quote(value)
        } else {
            value.clone()
        });
    }
    out
}

/// Format an associative array body: `([k]="v" )` (bash keeps a trailing space).
fn format_assoc_body(arr: &HashMap<String, String>) -> String {
    if arr.is_empty() {
        return "()".to_string();
    }
    let mut out = String::from("(");
    for pair in assoc_pairs(arr, true).chunks(2) {
        out.push_str(&format!("[{}]={} ", pair[0], pair[1]));
    }
    out.push(')');
    out
}

/// Split a `[key]=value` compound element into key and value words.
/// Returns `None` for an ordinary element.
pub(super) fn split_keyed_word(word: &Word) -> Option<(Word, Word, bool)> {
    let quoted_at = |i: usize| word.part_quoted.get(i).copied().unwrap_or(word.quoted);
    match word.parts.first() {
        Some(WordPart::Literal(s)) if s.starts_with('[') && !quoted_at(0) => {}
        _ => return None,
    }
    let mut depth = 0usize;
    for (pi, part) in word.parts.iter().enumerate() {
        let WordPart::Literal(s) = part else {
            continue;
        };
        if quoted_at(pi) {
            continue;
        }
        let start = if pi == 0 { 1 } else { 0 };
        if pi == 0 {
            depth = 1;
        }
        for (ci, c) in s.char_indices().skip(start) {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        let rest = &s[ci + 1..];
                        let (append, value_head) = if let Some(v) = rest.strip_prefix("+=") {
                            (true, v)
                        } else {
                            (false, rest.strip_prefix('=')?)
                        };
                        let key_head = if pi == 0 { &s[1..ci] } else { &s[..ci] };
                        let mut key_parts = Vec::new();
                        let mut key_quoted = Vec::new();
                        for (i, p) in word.parts.iter().enumerate().take(pi) {
                            if i == 0 {
                                if let WordPart::Literal(l) = p {
                                    key_parts.push(WordPart::Literal(l[1..].to_string()));
                                }
                            } else {
                                key_parts.push(p.clone());
                            }
                            key_quoted.push(quoted_at(i));
                        }
                        if pi == 0 || !key_head.is_empty() {
                            key_parts.push(WordPart::Literal(key_head.to_string()));
                            key_quoted.push(false);
                        }
                        let mut value_parts = Vec::new();
                        let mut value_quoted = Vec::new();
                        if !value_head.is_empty() {
                            value_parts.push(WordPart::Literal(value_head.to_string()));
                            value_quoted.push(false);
                        }
                        for (i, p) in word.parts.iter().enumerate().skip(pi + 1) {
                            value_parts.push(p.clone());
                            value_quoted.push(quoted_at(i));
                        }
                        // Neither side globs, so quoted text drops the escapes
                        // that keep it literal in a glob (`[1]='a,b'*`).
                        if word.quoted && word.has_unquoted_glob {
                            crate::parser::unescape_glob_parts(&mut key_parts);
                            crate::parser::unescape_glob_parts(&mut value_parts);
                        }
                        let make = |parts: Vec<WordPart>, quoted: Vec<bool>| Word {
                            quoted: !quoted.is_empty() && quoted.iter().all(|q| *q),
                            parts,
                            has_unquoted_glob: false,
                            part_quoted: quoted,
                            raw: None,
                        };
                        return Some((
                            make(key_parts, key_quoted),
                            make(value_parts, value_quoted),
                            append,
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

impl Interpreter {
    /// Kind of the live binding of `name` (no nameref resolution).
    pub(super) fn var_kind(&self, name: &str) -> VarKind {
        if self.scoped.assoc_arrays.contains_key(name) {
            VarKind::Assoc
        } else if self.scoped.arrays.contains_key(name) {
            VarKind::Indexed
        } else if self.scoped.variables.contains_key(name) || self.env.contains_key(name) {
            VarKind::Scalar
        } else {
            VarKind::Unset
        }
    }

    /// Is `name` local to any active function frame?
    pub(super) fn is_local_anywhere(&self, name: &str) -> bool {
        self.call_stack
            .iter()
            .any(|f| f.saved_vars.contains_key(name))
    }

    /// Does `name` exist as far as `declare -p` is concerned (set, or
    /// declared with attributes but no value)?
    fn declared(&self, name: &str) -> bool {
        self.var_kind(name) != VarKind::Unset
            || self.scoped.var_attrs.contains_key(name)
            || self.scoped.namerefs.contains_key(name)
            || self.is_local_anywhere(name)
    }

    /// Attribute letters of `name` in bash's order (`aAinrxlu`), or `-`.
    pub(super) fn attr_letters(&self, name: &str) -> String {
        let attrs = self.var_attrs_get(name);
        let mut s = String::new();
        match self.var_kind(name) {
            VarKind::Indexed => s.push('a'),
            VarKind::Assoc => s.push('A'),
            _ => {}
        }
        if attrs.contains(VarAttrs::INTEGER) {
            s.push('i');
        }
        if self.scoped.namerefs.contains_key(name) {
            s.push('n');
        }
        if attrs.contains(VarAttrs::READONLY) {
            s.push('r');
        }
        if attrs.contains(VarAttrs::EXPORT) || self.env.contains_key(name) {
            s.push('x');
        }
        if attrs.contains(VarAttrs::LOWER) {
            s.push('l');
        }
        if attrs.contains(VarAttrs::UPPER) {
            s.push('u');
        }
        if s.is_empty() {
            s.push('-');
        }
        s
    }

    /// One `declare -p` line for `name`, or `None` when it does not exist.
    pub(super) fn format_declare_line(&self, name: &str) -> Option<String> {
        if !self.declared(name) {
            return None;
        }
        let flags = self.attr_letters(name);
        let novalue = self.var_attrs_get(name).contains(VarAttrs::NOVALUE);
        let body = if let Some(target) = self.scoped.namerefs.get(name) {
            (!target.is_empty()).then(|| double_quote(target))
        } else {
            match self.var_kind(name) {
                // Computed from the live option state, never stored.
                VarKind::Scalar | VarKind::Unset if name == "SHELLOPTS" => Some(declare_quote(
                    &crate::builtins::shellopts_value(&self.scoped.variables),
                )),
                VarKind::Scalar | VarKind::Unset if name == "BASHOPTS" => Some(declare_quote(
                    &crate::builtins::bashopts_value(&self.scoped.variables),
                )),
                VarKind::Indexed => {
                    let arr = &self.scoped.arrays[name];
                    (!(arr.is_empty() && novalue)).then(|| format_indexed_body(arr))
                }
                VarKind::Assoc => {
                    let arr = &self.scoped.assoc_arrays[name];
                    (!(arr.is_empty() && novalue)).then(|| format_assoc_body(arr))
                }
                VarKind::Scalar => self
                    .scoped
                    .variables
                    .get(name)
                    .or_else(|| self.env.get(name))
                    .map(|v| declare_quote(v)),
                VarKind::Unset => None,
            }
        };
        Some(match body {
            Some(b) => format!("declare -{flags} {name}={b}\n"),
            None => format!("declare -{flags} {name}\n"),
        })
    }

    /// All variable names visible to listings, sorted, hidden ones dropped.
    pub(super) fn listable_names(&self) -> Vec<String> {
        let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        names.extend(self.scoped.variables.keys().cloned());
        names.extend(self.env.keys().cloned());
        names.extend(self.scoped.arrays.keys().cloned());
        names.extend(self.scoped.assoc_arrays.keys().cloned());
        let attrs = self.scoped.var_attrs.keys();
        names.extend(attrs.filter(|n| !n.ends_with("()")).cloned());
        names.extend(self.scoped.namerefs.keys().cloned());
        names
            .into_iter()
            // THREAT[TM-INF-017]: never list internal marker variables.
            .filter(|n| !is_hidden_variable(n) && !is_internal_variable(n))
            .collect()
    }

    /// Does `name` carry every attribute set in `want`?
    fn has_attrs(&self, name: &str, want: &AttrFlags) -> bool {
        let attrs = self.var_attrs_get(name);
        let kind = self.var_kind(name);
        (!want.indexed || kind == VarKind::Indexed)
            && (!want.assoc || kind == VarKind::Assoc)
            && (!want.integer || attrs.contains(VarAttrs::INTEGER))
            && (!want.nameref || self.scoped.namerefs.contains_key(name))
            && (!want.readonly || attrs.contains(VarAttrs::READONLY))
            && (!want.export || attrs.contains(VarAttrs::EXPORT) || self.env.contains_key(name))
            && (!want.lower || attrs.contains(VarAttrs::LOWER))
            && (!want.upper || attrs.contains(VarAttrs::UPPER))
    }

    /// Plain `declare` (and `set`) listing: `name=value`, set-style quoting.
    pub(super) fn format_set_listing(&self) -> String {
        let mut out = String::new();
        for name in self.listable_names() {
            if self.scoped.namerefs.contains_key(&name) {
                if let Some(t) = self.scoped.namerefs.get(&name)
                    && !t.is_empty()
                {
                    out.push_str(&format!("{name}={}\n", set_quote(t)));
                }
                continue;
            }
            match self.var_kind(&name) {
                VarKind::Indexed => {
                    out.push_str(&format!(
                        "{name}={}\n",
                        format_indexed_body(&self.scoped.arrays[&name])
                    ));
                }
                VarKind::Assoc => {
                    out.push_str(&format!(
                        "{name}={}\n",
                        format_assoc_body(&self.scoped.assoc_arrays[&name])
                    ));
                }
                VarKind::Scalar => {
                    let v = self
                        .scoped
                        .variables
                        .get(&name)
                        .or_else(|| self.env.get(&name))
                        .cloned()
                        .unwrap_or_default();
                    out.push_str(&format!("{name}={}\n", set_quote(&v)));
                }
                VarKind::Unset => {}
            }
        }
        out
    }

    /// Resolve a nameref chain to its final target. `Err` on a cycle.
    pub(super) fn resolve_nameref_strict(&self, name: &str) -> std::result::Result<String, ()> {
        if self.scoped.namerefs.is_empty() {
            return Ok(name.to_string());
        }
        let mut current = name.to_string();
        let mut seen = std::collections::HashSet::new();
        seen.insert(current.clone());
        loop {
            // `r[1]` where r is a nameref to `a` means `a[1]`.
            let (base, sub) = match current.find('[') {
                Some(b) => (current[..b].to_string(), Some(current[b..].to_string())),
                None => (current.clone(), None),
            };
            match self.scoped.namerefs.get(&base) {
                Some(target) if !target.is_empty() => {
                    let next = match (&sub, target.find('[')) {
                        (Some(s), None) => format!("{target}{s}"),
                        _ => target.clone(),
                    };
                    if !seen.insert(next.clone()) {
                        return Err(());
                    }
                    current = next;
                }
                _ => return Ok(current),
            }
        }
    }

    /// Entry point for `declare`/`typeset`/`local`/`export`/`readonly`.
    pub(super) async fn execute_declaration_builtin(
        &mut self,
        cmd: &str,
        kind: DeclKind,
        args: &[String],
        redirects: &[Redirect],
    ) -> Result<ExecResult> {
        let compounds = std::mem::take(&mut self.pending_compound_args);
        let result = self.run_declaration(cmd, kind, args, compounds).await?;
        self.apply_redirections(result, redirects).await
    }

    async fn run_declaration(
        &mut self,
        cmd: &str,
        kind: DeclKind,
        args: &[String],
        compounds: Vec<ParkedOperand>,
    ) -> Result<ExecResult> {
        // Options: only before the first operand.
        let mut opts = DeclOpts::default();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a == "--" {
                i += 1;
                break;
            }
            let (set, rest) = if let Some(r) = a.strip_prefix('-') {
                (true, r)
            } else if let Some(r) = a.strip_prefix('+') {
                (false, r)
            } else {
                break;
            };
            if rest.is_empty() || rest.contains('=') {
                break;
            }
            for c in rest.chars() {
                if !kind.allowed_options().contains(c) {
                    let sign = if set { '-' } else { '+' };
                    return Ok(ExecResult::err(
                        self.diag(format!(
                            "{cmd}: {sign}{c}: invalid option\n{}",
                            kind.usage(cmd)
                        )),
                        2,
                    ));
                }
                let flags = if set { &mut opts.on } else { &mut opts.off };
                match c {
                    'a' => flags.indexed = true,
                    'A' => flags.assoc = true,
                    'i' => flags.integer = true,
                    'n' if kind == DeclKind::Export => opts.off.export = true,
                    'n' => flags.nameref = true,
                    'r' => flags.readonly = true,
                    'x' => flags.export = true,
                    'l' => flags.lower = true,
                    'u' => flags.upper = true,
                    'p' => opts.print = true,
                    'f' => opts.functions = true,
                    'F' => opts.function_names = true,
                    'g' => opts.global = true,
                    _ => {} // t, I: accepted, no effect here
                }
            }
            i += 1;
        }
        let names = &args[i..];

        if kind == DeclKind::Local && self.local_frame_index().is_none() {
            // Bash quirk: outside a function, `local` fails, but its
            // `name=(...)` operands were already assigned as globals.
            for arg in names {
                if let Some(eq) = operand_eq_pos(arg)
                    && let Some(ParkedOperand::Compound(words)) =
                        parked_index(&arg[eq + 1..]).and_then(|n| compounds.get(n))
                {
                    let (lhs, append) = match arg[..eq].strip_suffix('+') {
                        Some(l) => (l, true),
                        None => (&arg[..eq], false),
                    };
                    if is_valid_var_name(lhs)
                        && !is_internal_variable(lhs)
                        && !self.is_var_readonly(lhs)
                    {
                        let assoc = self.var_kind(lhs) == VarKind::Assoc;
                        let words = words.clone();
                        self.assign_array_words(lhs, &words, append, assoc).await?;
                    }
                }
            }
            return Ok(ExecResult::err(
                self.diag("local: can only be used in a function\n"),
                1,
            ));
        }

        if opts.functions || opts.function_names {
            return Ok(self.declaration_functions(cmd, kind, &opts, names));
        }

        if names.is_empty() || opts.print {
            return Ok(self.declaration_listing(cmd, kind, &opts, names));
        }

        let mut stderr = String::new();
        let mut status = 0;
        for arg in names {
            if let Some(msg) = self
                .declare_operand(cmd, kind, &opts, arg, &compounds)
                .await?
            {
                stderr.push_str(&msg);
                status = 1;
            }
        }
        Ok(ExecResult {
            stderr: stderr.into(),
            exit_code: status,
            ..Default::default()
        })
    }

    fn declaration_functions(
        &mut self,
        cmd: &str,
        kind: DeclKind,
        opts: &DeclOpts,
        names: &[String],
    ) -> ExecResult {
        // `-F` lists names (`declare -f NAME` when listing all, the bare
        // name for an operand); `-f` prints bodies as bash's print_cmd does.
        let show = |name: &str, listing_all: bool| match self.scoped.functions.get(name) {
            Some(_) if opts.function_names && !listing_all => format!("{name}\n"),
            Some(f) => {
                let body = if opts.function_names {
                    String::new()
                } else {
                    format!("{}\n", crate::parser::function_string(name, &f.body))
                };
                let readonly = self.is_function_readonly(name);
                // The attributes are a line of their own after the body.
                match (opts.function_names, readonly) {
                    (_, true) if listing_all => format!("{body}declare -fr {name}\n"),
                    (true, _) => format!("declare -f {name}\n"),
                    _ => body,
                }
            }
            None => String::new(),
        };
        let mut out = String::new();
        let mut err = String::new();
        let mut status = 0;
        let mut make_readonly = Vec::new();
        if names.is_empty() {
            let only_readonly = kind == DeclKind::Readonly || opts.on.readonly;
            if kind != DeclKind::Export {
                let mut fnames: Vec<&String> = self
                    .scoped
                    .functions
                    .keys()
                    .filter(|name| !only_readonly || self.is_function_readonly(name))
                    .collect();
                fnames.shared_sort();
                for f in fnames {
                    out.push_str(&show(f, true));
                }
            }
        } else {
            let sets = opts.on.readonly || opts.on.export || opts.off.readonly || opts.off.export;
            for name in names {
                if !self.scoped.functions.contains_key(name.as_str()) {
                    status = 1;
                    if matches!(kind, DeclKind::Export | DeclKind::Readonly) {
                        err.push_str(&self.diag(format!("{cmd}: {name}: not a function\n")));
                    }
                } else if kind == DeclKind::Readonly || opts.on.readonly {
                    make_readonly.push(name);
                } else if opts.off.readonly && self.is_function_readonly(name) {
                    status = 1;
                    err.push_str(&self.diag(format!("{cmd}: {name}: readonly function\n")));
                } else if matches!(kind, DeclKind::Declare | DeclKind::Local) && !sets {
                    out.push_str(&show(name, opts.print));
                }
            }
        }
        for name in make_readonly {
            self.add_var_attr(&function_attrs_key(name), VarAttrs::READONLY);
        }
        ExecResult {
            stdout: out.into(),
            stderr: err.into(),
            exit_code: status,
            ..Default::default()
        }
    }

    fn declaration_listing(
        &self,
        cmd: &str,
        kind: DeclKind,
        opts: &DeclOpts,
        names: &[String],
    ) -> ExecResult {
        let mut out = String::new();
        if !names.is_empty() {
            let mut err = String::new();
            let mut status = 0;
            for name in names {
                match self.format_declare_line(name) {
                    Some(line) => out.push_str(&line),
                    None => {
                        err.push_str(&self.diag(format!("{cmd}: {name}: not found\n")));
                        status = 1;
                    }
                }
            }
            return ExecResult {
                stdout: out.into(),
                stderr: err.into(),
                exit_code: status,
                ..Default::default()
            };
        }
        let mut want = opts.on;
        match kind {
            DeclKind::Local => {
                if let Some(idx) = self.local_frame_index() {
                    let mut locals: Vec<&String> = self.call_stack[idx].saved_vars.keys().collect();
                    locals.shared_sort();
                    for name in locals {
                        if let Some(line) = self.format_declare_line(name) {
                            out.push_str(&line);
                        }
                    }
                }
                return ExecResult::ok(out);
            }
            DeclKind::Export => {
                if opts.off.export {
                    return ExecResult::ok(String::new());
                }
                want.export = true;
            }
            DeclKind::Readonly => want.readonly = true,
            DeclKind::Declare => {
                if !opts.print && !want.any() {
                    return ExecResult::ok(self.format_set_listing());
                }
            }
        }
        for name in self.listable_names() {
            if self.has_attrs(&name, &want)
                && let Some(line) = self.format_declare_line(&name)
            {
                out.push_str(&line);
            }
        }
        ExecResult::ok(out)
    }

    /// Process one operand. `Ok(Some(msg))` is a failed operand (status 1).
    async fn declare_operand(
        &mut self,
        cmd: &str,
        kind: DeclKind,
        opts: &DeclOpts,
        arg: &str,
        compounds: &[ParkedOperand],
    ) -> Result<Option<String>> {
        // Split NAME[=VALUE] / NAME+=VALUE.
        let (lhs, value, append) = match operand_eq_pos(arg) {
            Some(eq) => {
                let lhs = &arg[..eq];
                let (lhs, append) = match lhs.strip_suffix('+') {
                    Some(l) => (l, true),
                    None => (lhs, false),
                };
                let raw = &arg[eq + 1..];
                let value = match parked_index(raw).and_then(|n| compounds.get(n)) {
                    Some(ParkedOperand::Compound(words)) => DeclValue::Compound(words.clone()),
                    Some(ParkedOperand::Plain(value)) => DeclValue::Str(value.clone()),
                    None => DeclValue::Str(raw.to_string()),
                };
                (lhs, Some(value), append)
            }
            None => (arg, None, false),
        };
        let display_arg = || -> String {
            if let Some(plain) = unpark_plain(arg, compounds) {
                return plain;
            }
            match operand_eq_pos(arg) {
                Some(eq) if arg[eq + 1..].starts_with(COMPOUND_MARK) => {
                    format!("{}(...)", &arg[..=eq])
                }
                _ => arg.to_string(),
            }
        };

        // Validate the name (`name` or `name[subscript]`).
        let (base, subscript) = match lhs.find('[') {
            Some(b)
                if lhs.ends_with(']') && matches!(kind, DeclKind::Declare | DeclKind::Local) =>
            {
                (&lhs[..b], Some(lhs[b + 1..lhs.len() - 1].to_string()))
            }
            _ => (lhs, None),
        };
        if !is_valid_var_name(base) {
            return Ok(Some(self.diag(format!(
                "{cmd}: `{}': not a valid identifier\n",
                display_arg()
            ))));
        }
        // THREAT[TM-INJ-012/014/015]: internal marker names are never declared.
        if is_internal_variable(base) {
            return Ok(None);
        }

        let in_function = self.local_frame_index().is_some();
        let make_local = !opts.global
            && match kind {
                DeclKind::Local => true,
                DeclKind::Declare => in_function,
                _ => false,
            };

        // -n: declare a name reference.
        if opts.on.nameref && kind != DeclKind::Export {
            return Ok(self.declare_nameref(cmd, base, value, make_local, opts));
        }
        // +n: turn a nameref back into a plain variable holding the target.
        if opts.off.nameref
            && let Some(target) = self.scoped.namerefs.get(base).cloned()
        {
            self.remove_nameref(base);
            self.insert_variable_checked(base.to_string(), target);
            return Ok(None);
        }

        // Act on the nameref target unless the name is being made local.
        let target = if make_local && !self.is_local_in_current_frame(base) {
            lhs.to_string()
        } else {
            match self.resolve_nameref_strict(lhs) {
                Ok(t) => t,
                Err(()) => {
                    return Ok(Some(self.diag(format!(
                        "{cmd}: warning: {base}: circular name reference\n"
                    ))));
                }
            }
        };
        let (name, subscript) = match target.find('[') {
            Some(b) if target.ends_with(']') => (
                target[..b].to_string(),
                Some(target[b + 1..target.len() - 1].to_string()),
            ),
            _ => (target.clone(), subscript),
        };
        let name = name.as_str();

        // `declare -g x=v` under a local `x`: the global binding is the one
        // the outermost local saved.
        if opts.global
            && subscript.is_none()
            && let Some(DeclValue::Str(v)) = &value
            && let Some(idx) = self
                .call_stack
                .iter()
                .position(|f| f.saved_vars.contains_key(name))
        {
            let saved = self.call_stack[idx]
                .saved_vars
                .get(name)
                .cloned()
                .unwrap_or_default();
            if saved.attrs.is_some_and(|a| a.contains(VarAttrs::READONLY)) {
                return self.refuse_declared(cmd, kind, name, &value);
            }
            let new_value = if append {
                saved.value.clone().unwrap_or_default() + v
            } else {
                v.clone()
            };
            // THREAT[TM-DOS-060]: the saved value stays charged; budget the
            // size change like any other variable write.
            let old_len = saved.value.as_ref().map_or(0, String::len);
            let is_new = saved.value.is_none();
            let old_key_len = if is_new { 0 } else { name.len() };
            if let Err(error) = self.memory_budget.check_variable_insert(
                name.len(),
                new_value.len(),
                is_new,
                old_key_len,
                old_len,
                &self.memory_limits,
            ) {
                self.refuse(error);
                return Ok(None);
            }
            self.memory_budget.record_variable_insert(
                name.len(),
                new_value.len(),
                is_new,
                old_key_len,
                old_len,
            );
            if let Some(slot) = self.call_stack[idx].saved_vars.get_mut(name) {
                slot.value = Some(new_value);
            }
            return Ok(None);
        }

        // A key, or a list in a string, is text from an expanded argument.
        let is_list = |v: &str| {
            (opts.on.indexed || opts.on.assoc)
                && v.starts_with('(')
                && v.ends_with(')')
                && kind != DeclKind::Readonly
        };
        let argument_text = match (&value, &subscript) {
            (Some(DeclValue::Str(_)), Some(key)) => Some(self.argument_text(key)),
            (Some(DeclValue::Str(v)), None) if is_list(v) => Some(self.argument_text(v)),
            _ => None,
        };
        let mut new_local = false;
        if make_local && !self.is_local_in_current_frame(name) {
            if self.is_var_readonly(name) {
                return self.refuse_declared(cmd, kind, name, &value);
            }
            new_local = self.make_local(name);
        }

        // THREAT[TM-INJ-019/020/021]: refuse to change readonly variables and
        // surface the error so callers cannot mistake a silent skip for success.
        if self.is_var_readonly(name)
            && (value.is_some() || opts.off.readonly || opts.off.export && kind == DeclKind::Export)
        {
            return self.refuse_declared(cmd, kind, name, &value);
        }

        let is_compound = matches!(value, Some(DeclValue::Compound(_)));
        let (mut want_indexed, mut want_assoc) = (opts.on.indexed, opts.on.assoc);
        if kind == DeclKind::Readonly && !is_compound {
            // `readonly -a/-A` only shapes a compound value.
            want_indexed = false;
            want_assoc = false;
        }
        if subscript.is_some() && !want_assoc && self.var_kind(name) != VarKind::Assoc {
            want_indexed = true;
        }
        let kind_now = self.var_kind(name);
        let conversion = if want_assoc && kind_now == VarKind::Indexed {
            Some("indexed to associative")
        } else if want_indexed && kind_now == VarKind::Assoc {
            Some("associative to indexed")
        } else {
            None
        };
        if let Some(what) = conversion {
            let msg = self.diag(format!("{cmd}: {name}: cannot convert {what} array\n"));
            if is_compound {
                // With an array value bash abandons the whole command line.
                return Err(crate::error::Error::LineAbort(msg));
            }
            return Ok(Some(msg));
        }

        self.argument_text = argument_text;

        // Shape: create or convert to the requested array type.
        if want_assoc && kind_now != VarKind::Assoc {
            let mut arr = HashMap::new();
            if let Some(v) = self.remove_scalar_value(name) {
                arr.insert("0".to_string(), v);
            }
            let empty = arr.is_empty();
            self.insert_assoc_array_checked(name.to_string(), arr);
            if empty && value.is_none() {
                self.add_var_attr(name, VarAttrs::NOVALUE);
            }
        } else if want_indexed && !matches!(kind_now, VarKind::Indexed | VarKind::Assoc) {
            let mut arr = HashMap::new();
            if let Some(v) = self.remove_scalar_value(name) {
                arr.insert(0, v);
            }
            let empty = arr.is_empty();
            self.insert_array_checked(name.to_string(), arr);
            if empty && value.is_none() {
                self.add_var_attr(name, VarAttrs::NOVALUE);
            }
        } else if kind_now == VarKind::Unset
            && value.is_none()
            && !self.scoped.var_attrs.contains_key(name)
            && !self.is_local_in_current_frame(name)
        {
            self.add_var_attr(name, VarAttrs::NOVALUE);
        }

        // Attributes that shape the assigned value go on first.
        self.apply_declared_attrs(name, kind, opts);

        match value {
            None => {}
            Some(DeclValue::Compound(words)) => {
                if subscript.is_some() {
                    return Ok(Some(self.diag(format!(
                        "{cmd}: {name}: cannot assign list to array member\n"
                    ))));
                }
                let assoc = self.var_kind(name) == VarKind::Assoc;
                self.assign_array_words(name, &words, append, assoc).await?;
            }
            Some(DeclValue::Str(v)) => {
                let element = subscript.is_some();
                let assigned = if let Some(sub) = subscript {
                    self.assign_element(name, &sub, v, append).await
                } else if is_list(&v) {
                    // `declare -a x='(a b)'` re-parses the string as a list.
                    let assoc = self.var_kind(name) == VarKind::Assoc;
                    match self.parse_compound_text(name, &v) {
                        Ok(words) => self.assign_array_words(name, &words, append, assoc).await,
                        Err(e) => Err(e),
                    }
                } else {
                    if append {
                        self.append_scalar(name, v);
                    } else {
                        self.set_variable(name.to_string(), v);
                    }
                    Ok(())
                };
                if self.end_argument_text() {
                    if new_local && let Some(frame) = self.call_stack.last_mut() {
                        // The caller's binding is back; it is not shadowed.
                        frame.saved_vars.remove(name);
                        frame.local_arrays.remove(name);
                        frame.local_assoc_arrays.remove(name);
                    }
                    return Ok(Some(self.argument_text_diag(cmd, arg)));
                }
                match assigned {
                    // Only this argument fails, unlike with `a[-5]=1`.
                    Err(crate::error::Error::LineAbort(report))
                        if element
                            && report.ends_with(": bad array subscript\n")
                            && !self.has_arith_unbound() =>
                    {
                        return Ok(Some(report));
                    }
                    assigned => assigned?,
                }
            }
        }

        // Readonly last, so the value above could still be written.
        if opts.on.readonly || kind == DeclKind::Readonly {
            self.add_var_attr(name, VarAttrs::READONLY);
        }
        if self.var_attrs_get(name).contains(VarAttrs::EXPORT)
            && let Some(v) = self.scoped.variables.get(name).cloned()
        {
            self.insert_env_checked(name.to_string(), v);
        }
        Ok(None)
    }

    /// The report of a refused `declare`, `export` ... argument. `export` and
    /// `readonly` report it as an assignment does, and `declare a=(...)` on a
    /// readonly name ends the line (bash).
    fn refuse_declared(
        &self,
        cmd: &str,
        kind: DeclKind,
        name: &str,
        value: &Option<DeclValue>,
    ) -> Result<Option<String>> {
        let in_function = self.call_stack.iter().any(|frame| frame.is_function);
        if matches!(value, Some(DeclValue::Compound(_))) && !in_function {
            return Err(self.readonly_error(name));
        }
        if !matches!(kind, DeclKind::Export | DeclKind::Readonly) {
            return Ok(Some(
                self.diag(format!("{cmd}: {name}: readonly variable\n")),
            ));
        }
        let refused = self.readonly_error(name);
        if self.has_arith_unbound() {
            return Err(refused);
        }
        Ok(Some(refused.to_string()))
    }

    /// Apply `-i -l -u -x` / `+i +l +u +x` to `name`.
    fn apply_declared_attrs(&mut self, name: &str, kind: DeclKind, opts: &DeclOpts) {
        if opts.on.integer {
            self.add_var_attr(name, VarAttrs::INTEGER);
        }
        if opts.off.integer {
            self.remove_var_attr(name, VarAttrs::INTEGER);
        }
        // -l and -u replace each other; given together neither applies.
        if opts.on.lower && opts.on.upper {
            self.remove_var_attr(name, VarAttrs::LOWER);
            self.remove_var_attr(name, VarAttrs::UPPER);
        } else if opts.on.lower {
            self.add_var_attr(name, VarAttrs::LOWER);
            self.remove_var_attr(name, VarAttrs::UPPER);
        } else if opts.on.upper {
            self.add_var_attr(name, VarAttrs::UPPER);
            self.remove_var_attr(name, VarAttrs::LOWER);
        }
        if opts.off.lower {
            self.remove_var_attr(name, VarAttrs::LOWER);
        }
        if opts.off.upper {
            self.remove_var_attr(name, VarAttrs::UPPER);
        }
        if (opts.on.export || kind == DeclKind::Export) && !opts.off.export {
            self.add_var_attr(name, VarAttrs::EXPORT);
        }
        if opts.off.export {
            // Keep the value as a shell variable, drop it from the environment.
            if !self.scoped.variables.contains_key(name)
                && let Some(v) = self.env.get(name).cloned()
            {
                self.insert_variable_checked(name.to_string(), v);
            }
            self.remove_var_attr(name, VarAttrs::EXPORT);
            self.env_mut().remove(name);
        }
    }

    /// `declare -n name[=target]`.
    fn declare_nameref(
        &mut self,
        cmd: &str,
        name: &str,
        value: Option<DeclValue>,
        make_local: bool,
        opts: &DeclOpts,
    ) -> Option<String> {
        let target = match value {
            Some(DeclValue::Str(t)) => Some(t),
            Some(DeclValue::Compound(_)) => {
                return Some(self.diag(format!(
                    "{cmd}: {name}: reference variable cannot be an array\n"
                )));
            }
            None => None,
        };
        if let Some(t) = &target {
            if !valid_nameref_target(t) {
                return Some(self.diag(format!(
                    "{cmd}: `{t}': invalid variable name for name reference\n"
                )));
            }
            if t == name && !make_local {
                return Some(self.diag(format!(
                    "{cmd}: {name}: nameref variable self references not allowed\n"
                )));
            }
        }
        if make_local && !self.is_local_in_current_frame(name) {
            if self.is_var_readonly(name) {
                return Some(self.diag(format!("{cmd}: {name}: readonly variable\n")));
            }
            self.make_local(name);
        }
        if target.is_some() && self.is_var_readonly(name) {
            return Some(self.diag(format!("{cmd}: {name}: readonly variable\n")));
        }
        let target = match target {
            Some(t) => t,
            None => match self.scoped.namerefs.get(name) {
                Some(existing) => existing.clone(),
                None => match self.scoped.variables.get(name).cloned() {
                    // An existing value becomes the target when it is a name.
                    Some(v) if valid_nameref_target(&v) && v != name => {
                        self.remove_scalar_value(name);
                        v
                    }
                    Some(v) => {
                        return Some(self.diag(format!(
                            "{cmd}: `{v}': invalid variable name for name reference\n"
                        )));
                    }
                    None => String::new(),
                },
            },
        };
        self.remove_scalar_value(name);
        self.remove_var_attr(name, VarAttrs::NOVALUE);
        // `declare -n -x ref=x`: bash exports the reference itself, its
        // value being the target name.
        if opts.on.export && !target.is_empty() {
            self.add_var_attr(name, VarAttrs::EXPORT);
            self.insert_env_checked(name.to_string(), target.clone());
        }
        self.set_nameref(name, target);
        if opts.on.readonly {
            self.add_var_attr(name, VarAttrs::READONLY);
        }
        None
    }

    /// `name+=value` on a scalar (or element 0 of an array).
    pub(super) fn append_scalar(&mut self, name: &str, value: String) {
        let existing = self.expand_variable(name);
        if self.var_attrs_get(name).contains(VarAttrs::INTEGER) {
            let base = if existing.is_empty() {
                "0".to_string()
            } else {
                existing
            };
            self.set_variable(name.to_string(), format!("{base}+({value})"));
        } else {
            self.set_variable(name.to_string(), existing + &value);
        }
    }

    /// Apply the integer / case attributes of array `name` to an element
    /// value; `old` is the element being appended to.
    fn transform_element(&mut self, attrs: VarAttrs, old: Option<&str>, value: String) -> String {
        if attrs.contains(VarAttrs::INTEGER) {
            let expr = match old {
                Some(o) if !o.is_empty() => format!("{o}+({value})"),
                _ => value,
            };
            return self.evaluate_arithmetic_with_assign(&expr).to_string();
        }
        let value = match old {
            Some(o) => format!("{o}{value}"),
            None => value,
        };
        if attrs.contains(VarAttrs::LOWER) {
            value.to_lowercase()
        } else if attrs.contains(VarAttrs::UPPER) {
            value.to_uppercase()
        } else {
            value
        }
    }

    /// `name[sub]=value` / `name[sub]+=value` with the array's attributes.
    pub(super) async fn assign_element(
        &mut self,
        name: &str,
        sub: &str,
        value: String,
        append: bool,
    ) -> Result<()> {
        let attrs = self.var_attrs_get(name);
        if self.var_kind(name) == VarKind::Assoc {
            // A quoted key arrives as source text (`a["k"]=v`).
            let key = self.expand_raw_assoc_key(sub).await?;
            self.accept_argument_text();
            if key.is_empty() {
                return Err(self.report_error(&format!("{name}[{sub}]: bad array subscript")));
            }
            let old = if append {
                self.scoped
                    .assoc_arrays
                    .get(name)
                    .and_then(|a| a.get(&key))
                    .cloned()
            } else {
                None
            };
            let v = self.transform_element(attrs, old.as_deref(), value);
            self.set_assoc_element_checked(name.to_string(), key, v);
        } else {
            self.promote_scalar_to_indexed(name);
            // `a[$(cmd)]=v`: run the substitutions first (boxed: keeps
            // this future small on the assignment path).
            let expanded;
            let sub = match self.arith_source_number(sub).await? {
                Some(number) => {
                    expanded = number;
                    expanded.as_str()
                }
                None => sub,
            };
            let idx = self
                .indexed_write_subscript(name, sub)
                .map_err(crate::error::Error::LineAbort)?;
            self.accept_argument_text();
            let old = if append {
                Some(
                    self.scoped
                        .arrays
                        .get(name)
                        .and_then(|a| a.get(&idx))
                        .cloned()
                        .unwrap_or_default(),
                )
            } else {
                None
            };
            let v = self.transform_element(attrs, old.as_deref(), value);
            self.set_indexed_element_checked(name, idx, v);
        }
        self.remove_var_attr(name, VarAttrs::NOVALUE);
        Ok(())
    }

    /// Budgeted write of one indexed element.
    pub(super) fn set_indexed_element_checked(&mut self, name: &str, idx: usize, value: String) {
        let old_len = self
            .scoped
            .arrays
            .get(name)
            .and_then(|a| a.get(&idx))
            .map(String::len);
        let is_new = old_len.is_none();
        if !self.admit_array_write(usize::from(is_new), value.len(), old_len.unwrap_or(0)) {
            return;
        }
        self.arrays_mut()
            .entry(name.to_string())
            .or_default()
            .insert(idx, value);
    }

    /// A scalar written through a subscript becomes element 0 of an array.
    pub(super) fn promote_scalar_to_indexed(&mut self, name: &str) {
        if self.scoped.arrays.contains_key(name) || self.scoped.assoc_arrays.contains_key(name) {
            return;
        }
        let Some(v) = self.remove_scalar_value(name) else {
            return;
        };
        let mut arr = HashMap::new();
        arr.insert(0, v);
        self.insert_array_checked(name.to_string(), arr);
    }

    /// Parse `(...)` text into element words (`declare -a x='(a b)'`).
    fn parse_compound_text(&self, name: &str, text: &str) -> Result<Vec<Word>> {
        let src = format!("{name}={text}");
        let parser = Parser::with_limits(
            &src,
            self.limits.max_ast_depth,
            self.limits.max_parser_operations,
        )
        .with_execution_budget(self.execution_budget.clone());
        let script = parser.parse().map_err(|error| match error {
            // The text is data, not part of the script: its error ends the
            // line, as in bash, not the whole script.
            crate::Error::Parse { message, line, .. } => crate::Error::LineAbort(format!(
                "{}: array assign: line {}: {message}\n",
                self.diag_name(),
                line.max(1)
            )),
            error => error,
        })?;
        for cmd in &script.commands {
            if let Command::Simple(simple) = cmd
                && let Some(a) = simple.assignments.first()
                && let AssignmentValue::Array(words) = &a.value
            {
                return Ok(words.clone());
            }
        }
        Ok(Vec::new())
    }

    /// Expand compound-array element words and store them in `name`
    /// (`a=(x [3]=y)`, `m=([k]=v)`, `m=(k1 v1 k2 v2)`). Shared by
    /// assignment statements and the declaration builtins.
    pub(super) async fn assign_array_words(
        &mut self,
        name: &str,
        words: &[Word],
        append: bool,
        assoc: bool,
    ) -> Result<()> {
        let attrs = self.var_attrs_get(name);
        if assoc {
            // `A+=(...)` writes to the live array, `A=(...)` replaces it once
            // built: `A=([d]=${A[a]})` reads the old value, as in bash.
            let mut fresh = arrays::AssocArray::default();
            if append {
                self.remove_scalar_value(name);
                self.arrays_mut().remove(name);
            }
            let mut pending_key: Option<String> = None;
            // `A=([k]=v x)`: once the list starts with a subscript, a bare
            // element is an error (bash), not half of a key/value pair.
            let keyed_list = words.first().is_some_and(|w| split_keyed_word(w).is_some());
            for word in words {
                self.execution_budget.consume_work(1)?;
                if let Some((kw, vw, kappend)) = split_keyed_word(word) {
                    let key = self.expand_word(&kw).await?;
                    // Assoc values get no tilde expansion (`[k]=~` is `~`).
                    let val = self.expand_word(&no_tilde_word(&vw)).await?;
                    // `A=([k]=1 [k]+=2)` appends to the value from before the
                    // assignment (none), as bash does; `A+=(...)` to the live one.
                    let old = (kappend && append).then(|| {
                        self.scoped
                            .assoc_arrays
                            .get(name)
                            .and_then(|a| a.get(&key))
                            .cloned()
                            .unwrap_or_default()
                    });
                    if key.is_empty() {
                        let (key, eq) = (
                            crate::parser::word_text(&kw),
                            if kappend { "+=" } else { "=" },
                        );
                        self.skip_bad_element(&format!("[{key}]{eq}{val}"))?;
                        continue;
                    }
                    let v = self.transform_element(attrs, old.as_deref(), val);
                    self.put_assoc_element(name, append, &mut fresh, key, v)?;
                    continue;
                }
                if keyed_list {
                    let text = self.expand_word(word).await?;
                    let msg = self.diag(format!(
                        "{name}: {text}: must use subscript when assigning associative array\n"
                    ));
                    self.queue_shell_stderr(&crate::StreamData::from(msg));
                    continue;
                }
                let fields = self.expand_element_fields(word).await?;
                let (fields, _fields_lease) = fields.into_parts();
                for field in fields {
                    let field = field.into_inner();
                    match pending_key.take() {
                        Some(k) if k.is_empty() => self.skip_bad_element("\"\"")?,
                        Some(k) => {
                            let v = self.transform_element(attrs, None, field);
                            self.put_assoc_element(name, append, &mut fresh, k, v)?;
                        }
                        None => pending_key = Some(field),
                    }
                }
            }
            if let Some(k) = pending_key {
                self.put_assoc_element(name, append, &mut fresh, k, String::new())?;
            }
            // Everything has been expanded. Until here, `A+=(...)` can still be undone.
            self.accept_argument_text();
            if append {
                // `A+=()` on an unset name still makes it an array.
                self.assoc_arrays_mut().entry(name.to_string()).or_default();
            } else {
                self.remove_scalar_value(name);
                self.arrays_mut().remove(name);
                self.insert_assoc_array_checked(name.to_string(), fresh);
            }
        } else {
            // bash expands every element's value first, then evaluates the
            // subscripts in order against the array as it is being built:
            // `a=([0]=1+2 [a[0]]=x)` stores x at 3.
            enum Item {
                Keyed(BudgetedString, BudgetedString, bool),
                Fields(BudgetedVec<BudgetedString>),
            }
            // THREAT[TM-DOS-114]: duplicate indices still retain every expanded
            // value until subscripts run; lease both payloads and containers.
            let mut items = BudgetedVec::new(Some(&self.execution_budget))?;
            let mut field_count = 0usize;
            for word in words {
                self.execution_budget.consume_work(1)?;
                // Bash brace-expands indexed elements before spotting
                // `[i]=`, so `([2]=v{1,2})` stores the plain words
                // `[2]=v1 [2]=v2`; assoc elements never brace-expand.
                let braces = self.brace_expand_word(word).is_some();
                if let Some((kw, vw, kappend)) = split_keyed_word(word).filter(|_| !braces) {
                    let key_text = self.expand_array_word(&kw).await?;
                    // `[k]=~:~` tilde-expands like an assignment value.
                    let (vw, _tilde_leases) = self.tilde_assignment_value(&vw)?;
                    let val = self.expand_array_word(&vw).await?;
                    items.try_push(Item::Keyed(key_text, val, kappend))?;
                    continue;
                }
                let fields = self.expand_element_fields(word).await?;
                // More elements than any array may hold: stop expanding.
                field_count = field_count.saturating_add(fields.len());
                self.check_array_literal_len(field_count)?;
                items.try_push(Item::Fields(fields))?;
            }
            let (items, _items_lease) = items.into_parts();
            self.accept_argument_text();
            self.assoc_arrays_mut().remove(name);
            if append {
                self.promote_scalar_to_indexed(name);
                self.arrays_mut().entry(name.to_string()).or_default();
            } else {
                self.remove_scalar_value(name);
                self.insert_array_checked(name.to_string(), arrays::IndexedArray::default());
            }
            // Elements go straight into the live array: `a+=(x)` costs one
            // write, whatever `a` holds (#3202), and a write past the limit
            // is refused like `a[i]=x` (#3201).
            let mut next = self.indexed_next(name);
            for item in items {
                match item {
                    Item::Keyed(key_text, val, kappend) => {
                        let raw = match self.try_evaluate_arithmetic_with_assign(&key_text) {
                            Ok(v) => v,
                            Err(msg) => {
                                return Err(crate::error::Error::LineAbort(
                                    self.arith_diag("", &msg),
                                ));
                            }
                        };
                        let idx = if raw < 0 {
                            let i = self.indexed_next(name) as i64 + raw;
                            if i < 0 {
                                // Reported; the other elements are stored.
                                let eq = if kappend { "+=" } else { "=" };
                                self.skip_bad_element(&format!("[{}]{eq}{}", &*key_text, &*val))?;
                                continue;
                            }
                            i as usize
                        } else {
                            raw as usize
                        };
                        let old = kappend.then(|| {
                            self.scoped
                                .arrays
                                .get(name)
                                .and_then(|a| a.get(&idx))
                                .cloned()
                                .unwrap_or_default()
                        });
                        let v = self.transform_element(attrs, old.as_deref(), val.into_inner());
                        self.set_indexed_element_checked(name, idx, v);
                        self.check_refused()?;
                        next = idx.saturating_add(1);
                    }
                    Item::Fields(fields) => {
                        let (fields, _fields_lease) = fields.into_parts();
                        for field in fields {
                            let v = self.transform_element(attrs, None, field.into_inner());
                            self.set_indexed_element_checked(name, next, v);
                            self.check_refused()?;
                            next = next.saturating_add(1);
                        }
                    }
                }
            }
        }
        self.remove_var_attr(name, VarAttrs::NOVALUE);
        Ok(())
    }

    /// An element of `a=(...)` with a subscript that names none: reported, and
    /// the others are stored.
    fn skip_bad_element(&mut self, element: &str) -> Result<()> {
        if self.argument_text_refused() {
            return Ok(());
        }
        let report = self.report_error(&format!("{element}: bad array subscript"));
        if self.has_arith_unbound() {
            return Err(report);
        }
        self.queue_shell_stderr(&report.to_string().into());
        Ok(())
    }

    fn indexed_next(&self, name: &str) -> usize {
        self.scoped
            .arrays
            .get(name)
            .map_or(0, arrays::IndexedArray::next_index)
    }

    /// Fail once a compound assignment has more elements than an array may
    /// hold, before the rest of it is expanded.
    fn check_array_literal_len(&self, len: usize) -> Result<()> {
        crate::limits::MemoryBudget::default()
            .check_array_entries(len, &self.memory_limits)
            .map_err(crate::error::Error::ResourceLimit)
    }

    /// One element of `A+=(...)` (stored) or `A=(...)` (collected in `fresh`).
    fn put_assoc_element(
        &mut self,
        name: &str,
        append: bool,
        fresh: &mut arrays::AssocArray,
        key: String,
        value: String,
    ) -> Result<()> {
        if append {
            self.set_assoc_element_checked(name.to_string(), key, value);
            return self.check_refused();
        }
        fresh.insert(key, value);
        self.check_array_literal_len(fresh.len())
    }

    /// Expand one unkeyed compound element into fields: word splitting for
    /// unquoted expansions, `"${a[@]}"` splats, brace
    /// expansion and globbing for unquoted literals.
    async fn expand_element_fields(&mut self, word: &Word) -> Result<BudgetedVec<BudgetedString>> {
        // Brace expansion runs first on the unexpanded word, as for command
        // arguments: `a=("x"{1,2})` gives `x1 x2`, `a=('{a,b}')` stays literal.
        let Some(braced) = self.brace_expand_word(word) else {
            let fields = self.expand_element_word(word).await?;
            return self.lease_array_fields(fields);
        };
        let mut fields = BudgetedVec::new(Some(&self.execution_budget))?;
        for w in &braced {
            let expanded = self.expand_element_word(w).await?;
            let leased = self.lease_array_fields(expanded)?;
            let (expanded, _lease) = leased.into_parts();
            for field in expanded {
                fields.try_push(field)?;
            }
        }
        Ok(fields)
    }

    fn lease_array_fields(&self, fields: Vec<String>) -> Result<BudgetedVec<BudgetedString>> {
        let mut leased = BudgetedVec::new(Some(&self.execution_budget))?;
        for field in fields {
            leased.try_push(BudgetedString::try_from_string(
                field,
                Some(&self.execution_budget),
            )?)?;
        }
        Ok(leased)
    }

    /// One brace-expanded compound element: splitting, splats, then globbing
    /// for words with unquoted literal text.
    async fn expand_element_word(&mut self, word: &Word) -> Result<Vec<String>> {
        // `a=("x,"*$v ${w}"y")`: the unquoted part of a mixed word splits too.
        let is_unquoted_expansion = word
            .parts
            .iter()
            .enumerate()
            .any(|(i, p)| !Self::part_is_quoted(word, i) && Self::is_field_split_expansion(p));
        let is_splat = word.quoted
            && word.parts.len() == 1
            && matches!(
                &word.parts[0],
                WordPart::ArrayAccess { index, .. } if index == "@"
            )
            || word.quoted
                && word.parts.len() == 1
                && matches!(&word.parts[0], WordPart::Variable(n) if n == "@");
        if is_unquoted_expansion {
            // Split and pathname-expanded like command words:
            // `p='*.txt'; a=($p)` holds the matching files.
            let (split, escaped) = self.expand_word_to_glob_fields(word).await?;
            let split = self.lease_array_fields(split)?;
            let mut fields = Vec::new();
            for field in split.iter() {
                match self.expand_glob_item(field, escaped).await {
                    Ok(items) => fields.extend(items),
                    Err(pat) => return Err(self.failglob_abort(&pat)),
                }
            }
            return Ok(fields);
        }
        // `"${a[@]:1}"`, `"x${a[@]}y"`: a quoted word with an `@` splat
        // keeps one field per element.
        if is_splat || word.quoted && !word.has_unquoted_glob && word_has_at_splat(word) {
            return self.expand_word_to_fields(word).await;
        }
        // The glob escapes stay in until the glob ran: `a=('*'x*)` matches a
        // literal star.
        let value = Box::pin(self.expand_word_buffer(word, None, true)).await?;
        let literal_only = word.parts.iter().all(|p| matches!(p, WordPart::Literal(_)));
        let globbable = if word.quoted {
            word.has_unquoted_glob
        } else {
            literal_only
        };
        if !globbable {
            return Ok(vec![value.into_inner()]);
        }
        match self
            .expand_glob_item(&value, word.quoted && word.has_unquoted_glob)
            .await
        {
            Ok(items) => Ok(items),
            Err(pat) => Err(self.failglob_abort(&pat)),
        }
    }

    /// `shopt -s failglob` with no match in an array literal: bash reports
    /// `no match` and abandons the rest of the line, status 1.
    fn failglob_abort(&mut self, pattern: &str) -> crate::error::Error {
        self.last_exit_code = 1;
        self.report_error(&format!("no match: {pattern}"))
    }
}

/// `word` with its unquoted literal `~`s taken literally.
fn no_tilde_word(word: &Word) -> std::borrow::Cow<'_, Word> {
    let has_tilde = word
        .parts
        .iter()
        .any(|p| matches!(p, WordPart::Literal(s) if s.contains('~')));
    if !has_tilde {
        return std::borrow::Cow::Borrowed(word);
    }
    let mut out = word.clone();
    out.part_quoted = word
        .parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            matches!(p, WordPart::Literal(s) if s.contains('~'))
                || word.part_quoted.get(i).copied().unwrap_or(word.quoted)
        })
        .collect();
    std::borrow::Cow::Owned(out)
}

/// A part that expands to one field per element inside double quotes.
fn word_has_at_splat(word: &Word) -> bool {
    word.parts.iter().any(|p| match p {
        WordPart::ArrayAccess { index, .. } => index == "@",
        WordPart::Variable(n) => n == "@",
        WordPart::Substring { name, .. } => name == "@" || name.ends_with("[@]"),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_bash() {
        assert_eq!(declare_quote("a\"b$c`d\\e"), "\"a\\\"b\\$c\\`d\\\\e\"");
        assert_eq!(declare_quote("x\ny"), "$'x\\ny'");
        assert_eq!(ansic_quote("a\x01\x7f'"), "$'a\\001\\177\\''");
        assert_eq!(set_quote("abc"), "abc");
        assert_eq!(set_quote("a b"), "'a b'");
        assert_eq!(set_quote("it's"), "'it'\\''s'");
        assert_eq!(set_quote("a\tb c"), "$'a\\tb c'");
    }

    #[test]
    fn assoc_order_follows_bash_hash_buckets() {
        let m: HashMap<String, String> = ["k", "j", "a", "b", "zz", "x1"]
            .iter()
            .map(|k| (k.to_string(), String::new()))
            .collect();
        let keys: Vec<&str> = assoc_keys_bash_order(&m)
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["x1", "k", "j", "b", "a", "zz"]);
    }

    #[test]
    fn keyed_elements_split_into_key_and_value() {
        let script = Parser::new(r#"a=([k]="hello world" [i+1]+=x plain)"#)
            .parse()
            .unwrap();
        let Command::Simple(cmd) = &script.commands[0] else {
            panic!("expected a simple command");
        };
        let AssignmentValue::Array(words) = &cmd.assignments[0].value else {
            panic!("expected an array assignment");
        };
        assert_eq!(words.len(), 3);
        let (k, v, append) = split_keyed_word(&words[0]).expect("keyed");
        assert_eq!(
            (k.to_string(), v.to_string(), append),
            ("k".into(), "hello world".into(), false)
        );
        let (k, _, append) = split_keyed_word(&words[1]).expect("keyed");
        assert_eq!((k.to_string(), append), ("i+1".into(), true));
        assert!(split_keyed_word(&words[2]).is_none());
    }

    #[test]
    fn nameref_targets() {
        assert!(valid_nameref_target("a"));
        assert!(valid_nameref_target("a[1]"));
        assert!(!valid_nameref_target("1x"));
        assert!(!valid_nameref_target("@"));
        assert!(!valid_nameref_target("a b"));
    }
}
