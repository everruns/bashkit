//! Word and parameter expansion.
//!
//! Split out of interpreter/mod.rs: the core `expand_word` /
//! `expand_word_to_fields` pipeline, parameter-expansion operators
//! (`${x:-y}`, `${x/a/b}`, `${x#p}`, ...), IFS field splitting, operand
//! quoting, and pattern matching helpers. Command-substitution and
//! subshell-snapshot machinery stay in the parent module.
//!
//! Important decision: an unquoted word with more than one part is split
//! part by part (`split_word_segments`): literal and quoted parts are
//! protected, only expansion results split, and a used `${v:-"..."}`
//! operand contributes its own quoted/unquoted parts. A lone expansion
//! keeps the cheaper whole-string `ifs_split` path.
//!
//! Important decision: mixed glob words escape expansion output per part's
//! quote flag; unquoted parts stay active patterns. The substitution byte
//! charge uses the same decision before allocating the escaped output.
//!
//! Important decision: tilde expansion is decided per unquoted literal part
//! at expansion time (`tilde_expand_word_literal`): a prefix that runs into
//! another part (`~"x"`, `~$v`) is not a tilde prefix. Assignment values
//! are pre-resolved by `tilde_assignment_value` (after `=` and each `:`);
//! `${...}` operands use the `operand_tilde` flag, set per operator.
//! Tilde directories are borrowed; expanded buffers reserve capacity before
//! allocation and keep their leases through preprocessing and word consumption.

use super::*;
use crate::shared_sort::SharedSort as _;

/// Case change for `${v^}`, `${v,}` and `${v~}`.
#[derive(Clone, Copy)]
enum CaseChange {
    Upper,
    Lower,
    Toggle,
}

impl Interpreter {
    /// Elements of `name` as `${name[@]}` sees them, as `(key, value)`:
    /// an associative array in bash's hash order, an indexed array by
    /// index, and a set scalar as its element 0 (`x=5; echo ${x[@]}
    /// ${!x[@]}` prints `5 0`). `None` when the name has no value.
    pub(super) fn array_view(&self, name: &str) -> Option<Vec<(String, String)>> {
        let name = self.resolve_nameref(name);
        if let Some(arr) = self.scoped.assoc_arrays.get(name) {
            return Some(
                super::declare::assoc_keys_bash_order(arr)
                    .into_iter()
                    .map(|k| (k.clone(), arr[k].clone()))
                    .collect(),
            );
        }
        if let Some(arr) = self.scoped.arrays.get(name) {
            let mut items: Vec<_> = arr.iter().collect();
            items.sort_unstable_by_key(|(i, _)| **i);
            return Some(
                items
                    .into_iter()
                    .map(|(i, v)| (i.to_string(), v.clone()))
                    .collect(),
            );
        }
        self.scalar_value(name).map(|v| vec![("0".to_string(), v)])
    }

    /// Values of `${name[@]}` (see [`Self::array_view`]).
    pub(super) fn array_values(&self, name: &str) -> Vec<String> {
        self.array_view(name)
            .map(|items| items.into_iter().map(|(_, v)| v).collect())
            .unwrap_or_default()
    }

    /// Keys of `${!name[@]}` (see [`Self::array_view`]).
    pub(super) fn array_keys(&self, name: &str) -> Vec<String> {
        self.array_view(name)
            .map(|items| items.into_iter().map(|(k, _)| k).collect())
            .unwrap_or_default()
    }

    /// The value of a plain (non-array) variable, if set.
    fn scalar_value(&self, name: &str) -> Option<String> {
        self.scoped
            .variables
            .get(name)
            .or_else(|| self.env.get(name))
            .cloned()
    }

    /// `${x[i]}` on a scalar `x`: element 0 (or -1) is the scalar itself.
    fn scalar_element(&self, name: &str, index: &str) -> Option<String> {
        if self.scoped.arrays.contains_key(name) || self.scoped.assoc_arrays.contains_key(name) {
            return None;
        }
        let value = self.scalar_value(name)?;
        matches!(self.evaluate_arithmetic(index), 0 | -1).then_some(value)
    }

    /// Expand an array access expression (`${arr[index]}`).
    pub(super) fn expand_array_access_part(&self, name: &str, index: &str) -> String {
        self.array_element(name, index).unwrap_or_default()
    }

    /// `${arr[index]}`, or `None` when that element is not set (what
    /// `set -u` reports). `@`/`*` always count as set, even when empty.
    pub(super) fn array_element(&self, name: &str, index: &str) -> Option<String> {
        let resolved_name = self.resolve_nameref(name);
        let (arr_name, extra_index) = parse_embedded_array_ref(resolved_name)
            .map(|(arr_name, idx_part)| (arr_name, Some(idx_part.to_string())))
            .unwrap_or((resolved_name, None));

        if index == "@" || index == "*" {
            let sep = if index == "*" {
                self.get_ifs_separator()
            } else {
                " ".to_string()
            };
            return Some(self.array_values(arr_name).join(&sep));
        }
        if let Some(extra_idx) = extra_index {
            if let Some(arr) = self.scoped.assoc_arrays.get(arr_name) {
                return arr.get(&extra_idx).cloned();
            }
            let idx: usize = self.evaluate_arithmetic(&extra_idx).try_into().unwrap_or(0);
            return self.scoped.arrays.get(arr_name)?.get(&idx).cloned();
        }
        if let Some(arr) = self.scoped.assoc_arrays.get(arr_name) {
            let key = self.expand_variable_or_literal(index);
            if key.is_empty() {
                self.warn_bad_subscript(name);
            }
            return arr.get(&key).cloned();
        }
        if let Some(arr) = self.scoped.arrays.get(arr_name) {
            return self
                .read_indexed_array_subscript(arr_name, index)
                .and_then(|idx| arr.get(&idx))
                .cloned();
        }
        self.scalar_element(arr_name, index)
    }

    /// `${#v}`: characters, or bytes when the shell's locale is C/POSIX.
    pub(super) fn shell_length(&self, value: &str) -> usize {
        if self.is_c_locale() {
            value.len()
        } else {
            value.chars().count()
        }
    }

    /// The locale comes from `LC_ALL`, then `LC_CTYPE`, then `LANG`, the first
    /// one set and non-empty. With none set bashkit stays UTF-8 (bash would
    /// fall back to C), so only an explicit `C`/`POSIX` counts.
    pub(super) fn is_c_locale(&self) -> bool {
        ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .map(|name| self.expand_variable(name))
            .find(|v| !v.is_empty())
            .is_some_and(|v| matches!(v.as_str(), "C" | "POSIX"))
    }

    /// `${v@A}`: a statement that sets `v` again. A whole array is printed as
    /// `declare -p` does; an element (or `${a@A}`, element 0) gives its value
    /// with the name and attributes of its array.
    fn assignment_statement(&self, name: &str) -> String {
        if matches!(name, "@" | "*") {
            let words = self.resolve_param_expansion_elements(name);
            return match words {
                Some(words) if !words.is_empty() => {
                    format!("set -- {}", self.quoted_elements(&words))
                }
                _ => String::new(),
            };
        }
        let base = name.split('[').next().unwrap_or(name);
        // Positional and special parameters cannot be assigned.
        if !base.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            return String::new();
        }
        let base = self.resolve_nameref(base);
        let base = base.split('[').next().unwrap_or(base);
        let is_array =
            self.scoped.arrays.contains_key(base) || self.scoped.assoc_arrays.contains_key(base);
        if is_array && (name.ends_with("[@]") || name.ends_with("[*]")) {
            let mut line = self.format_declare_line(base).unwrap_or_default();
            line.pop(); // listing newline
            return self.within_expansion_cap(line);
        }
        let (is_set, value) = self.resolve_param_expansion_name(name);
        let letters = self.attr_letters(base);
        let declare = match letters.as_str() {
            "-" => String::new(),
            letters => format!("declare -{letters} "),
        };
        if is_set {
            let value = Self::transform_value(&value, 'Q');
            self.within_expansion_cap(format!("{declare}{base}={value}"))
        } else if declare.is_empty() {
            String::new()
        } else {
            format!("{declare}{base}")
        }
    }

    /// THREAT[TM-DOS]: `text`, or nothing and an error when it is too long.
    fn within_expansion_cap(&self, text: String) -> String {
        if text.len() > Self::MAX_EXPANSION_RESULT_BYTES {
            self.refuse_expansion_size();
            return String::new();
        }
        text
    }

    /// `'a' 'b c'`: every element quoted, as one string.
    fn quoted_elements(&self, elements: &[String]) -> String {
        let mut out = String::new();
        for element in elements {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&Self::transform_value(element, 'Q'));
            if out.len() > Self::MAX_EXPANSION_RESULT_BYTES {
                return self.within_expansion_cap(out);
            }
        }
        out
    }

    /// `${a[@]@K}` (`quoted`, one string) and `${a[@]@k}` (a word for each key
    /// and value). `None` when `name` is not a whole array.
    fn array_pairs(&self, name: &str, quoted: bool) -> Option<Vec<String>> {
        let base = name
            .strip_suffix("[@]")
            .or_else(|| name.strip_suffix("[*]"))?;
        let base = self.resolve_nameref(base);
        let pairs = if let Some(arr) = self.scoped.arrays.get(base) {
            super::declare::indexed_pairs(arr, quoted)
        } else {
            super::declare::assoc_pairs(self.scoped.assoc_arrays.get(base)?, quoted)
        };
        let size: usize = pairs.iter().map(|p| p.len() + 1).sum();
        if size > Self::MAX_EXPANSION_RESULT_BYTES {
            self.refuse_expansion_size();
            return Some(Vec::new());
        }
        if !quoted || pairs.is_empty() {
            return Some(pairs);
        }
        let mut line = pairs.join(" ");
        if self.scoped.assoc_arrays.contains_key(base) {
            line.push(' '); // as bash
        }
        Some(vec![line])
    }

    /// Apply a `${var@operator}` transformation.
    pub(super) fn apply_transformation(&self, name: &str, operator: char) -> String {
        if operator == 'A' {
            return self.assignment_statement(name);
        }
        if matches!(operator, 'K' | 'k') {
            if let Some(pairs) = self.array_pairs(name, operator == 'K') {
                return pairs.join(" ");
            }
            // Anything else is quoted, as by `@Q`.
            return self.apply_transformation(name, 'Q');
        }
        // `${v@a}`: the variable's attribute letters, the same ones
        // `declare -p` prints. A subscript picks the array, a nameref its
        // target, and `${a[@]@a}` repeats the letters once per element.
        if operator == 'a' {
            let base = name.split('[').next().unwrap_or(name);
            let letters = self.attr_letters(self.resolve_nameref(base));
            let letters = if letters == "-" {
                String::new()
            } else {
                letters
            };
            if Self::is_multi_substring(name) {
                let count = self
                    .resolve_param_expansion_elements(name)
                    .map_or(0, |elems| elems.len());
                return vec![letters; count].join(" ");
            }
            return letters;
        }
        // `${a[@]@Q}`, `${@@U}`: value transforms apply to each element.
        if matches!(operator, 'Q' | 'E' | 'P' | 'u' | 'U' | 'L')
            && let Some(elems) = self.resolve_param_expansion_elements(name)
        {
            // THREAT[TM-DOS]: same output cap as per-element pattern ops.
            let mut out = String::new();
            for v in &elems {
                let t = Self::transform_value(v, operator);
                if out.len().saturating_add(t.len() + 1) > Self::MAX_EXPANSION_RESULT_BYTES {
                    self.refuse_expansion_size();
                    return elems.join(" ");
                }
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&t);
            }
            return out;
        }
        let (is_set, value) = self.resolve_param_expansion_name(name);
        let value = if name.contains('[') {
            value
        } else {
            self.expand_variable(name)
        };
        match operator {
            // An unset variable quotes to nothing, not `''`.
            'Q' if !is_set && value.is_empty() => String::new(),
            _ => Self::transform_value(&value, operator),
        }
    }

    /// The `${v@op}` transforms that depend only on the value.
    fn transform_value(value: &str, operator: char) -> String {
        match operator {
            // Control characters force bash's `$'...'` form.
            'Q' | 'K' | 'k' if super::declare::ansic_should_quote(value) => {
                super::declare::ansic_quote(value)
            }
            'Q' | 'K' | 'k' => format!("'{}'", value.replace('\'', "'\\''")),
            'E' => value
                .replace("\\n", "\n")
                .replace("\\t", "\t")
                .replace("\\\\", "\\"),
            'U' => value.to_uppercase(),
            'u' => {
                let mut chars = value.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
            'L' => value.to_lowercase(),
            _ => value.to_string(),
        }
    }

    // THREAT[TM-DOS-089]: Box::pin the expand_word future to cap per-level
    // stack usage. Without this, the async state machine of expand_word (which
    // contains all WordPart match arms) is inlined into the caller's future,
    // causing stack overflow at moderate command substitution depths.
    pub(super) fn expand_word<'a>(
        &'a mut self,
        word: &'a Word,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let expanded = self.expand_word_inner(word, None).await?;
            // A `QuotedGlobWord` carries glob escapes for its quoted text;
            // contexts that do not glob (command names, redirect targets,
            // operands) want the text itself.
            if word.quoted && word.has_unquoted_glob {
                Ok(Self::glob_path_unescape(&expanded))
            } else {
                Ok(expanded)
            }
        })
    }

    /// Quote expansion output that came from a quoted segment of a mixed word.
    /// THREAT[TM-INF-022]: Quoted user-controlled values must stay literal; only
    /// unquoted suffix/prefix glob syntax in the source word may drive expansion.
    /// The one definition of which characters the quoting above escapes.
    ///
    /// THREAT[TM-DOS-115]: `expansion_appended_len` charges the execution budget
    /// for what `append_expansion_for_word` is about to append, so both must
    /// agree on this set. Keeping it in one place stops the byte charge from
    /// silently under-counting when a metacharacter is added.
    fn needs_glob_escape(ch: char) -> bool {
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

    pub(super) fn quote_expansion_for_quoted_glob(value: &str) -> String {
        let mut quoted = String::with_capacity(value.len());
        for ch in value.chars() {
            if Self::needs_glob_escape(ch) {
                quoted.push('\\');
            }
            quoted.push(ch);
        }
        quoted
    }

    /// How many bytes `append_expansion_for_word` will append for `value`,
    /// counted before anything is allocated so the budget is charged first.
    fn expansion_appended_len(word: &Word, part_quoted: bool, value: &str) -> usize {
        if word.has_unquoted_glob && part_quoted {
            value
                .chars()
                .map(|ch| ch.len_utf8() + usize::from(Self::needs_glob_escape(ch)))
                .sum()
        } else {
            value.len()
        }
    }

    fn append_expansion_for_word(
        result: &mut BudgetedString,
        word: &Word,
        part_quoted: bool,
        value: &str,
    ) -> Result<()> {
        if word.has_unquoted_glob && part_quoted {
            for ch in value.chars() {
                if Self::needs_glob_escape(ch) {
                    result.try_push('\\')?;
                }
                result.try_push(ch)?;
            }
        } else {
            result.try_push_str(value)?;
        }
        Ok(())
    }

    /// Compound-array values remain live until subscript evaluation.
    pub(super) async fn expand_array_word(&mut self, word: &Word) -> Result<BudgetedString> {
        let expanded = Box::pin(self.expand_word_buffer(word, None, true)).await?;
        if word.quoted && word.has_unquoted_glob {
            let mut unescaped = BudgetedString::new(Some(&self.execution_budget))?;
            let mut chars = expanded.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == '\\'
                    && chars
                        .peek()
                        .is_some_and(|next| Self::needs_glob_escape(*next))
                {
                    unescaped.try_push(chars.next().unwrap_or(ch))?;
                } else {
                    unescaped.try_push(ch)?;
                }
            }
            Ok(unescaped)
        } else {
            Ok(expanded)
        }
    }

    /// Expand a word used as a pattern (`case` item, `[[ == ]]` operand).
    /// Quoted text must match literally, so a fully quoted word has every
    /// glob metacharacter escaped. A mixed word (`QuotedGlobWord`) already
    /// carries escapes for its quoted literals from the lexer and for its
    /// quoted expansions from `append_expansion_for_word`.
    pub(super) async fn expand_pattern_word(&mut self, word: &Word) -> Result<String> {
        self.pattern_word = true;
        let expanded = Box::pin(self.expand_word_inner(word, None)).await;
        self.pattern_word = false;
        let expanded = expanded?;
        if word.quoted && !word.has_unquoted_glob {
            Ok(Self::quote_expansion_for_quoted_glob(&expanded))
        } else {
            Ok(expanded)
        }
    }

    /// `prompts`: the `${x@P}` values of `word`, computed up front by
    /// `expand_word_special` (last part first) so the `P` arm below needs no
    /// await of its own (an await there cost ~12 KB of stack at depth 32).
    pub(super) async fn expand_word_inner(
        &mut self,
        word: &Word,
        prompts: Option<Vec<String>>,
    ) -> Result<String> {
        // THREAT[TM-DOS-089]: pin the buffer future so the loop state machine
        // lives on the heap, not in this frame. Every `$(...)` nesting level
        // awaits through here; an inline child future grows per-level stack
        // and aborts depth-32 under coverage instrumentation (cf. #1089).
        Ok(Box::pin(self.expand_word_buffer(word, prompts, false))
            .await?
            .into_inner())
    }

    pub(super) async fn expand_word_buffer(
        &mut self,
        word: &Word,
        mut prompts: Option<Vec<String>>,
        leased: bool,
    ) -> Result<BudgetedString> {
        if prompts.is_none()
            && (Self::has_indirect_part(word) || Self::has_prompt_part(word))
            && let Some(expanded) = self.expand_word_special(word).await?
        {
            return Ok(BudgetedString::try_from_string(
                expanded,
                leased.then_some(&self.execution_budget),
            )?);
        }
        // Taken at once, so a word nested in this one never sees it.
        let in_pattern = std::mem::take(&mut self.pattern_word);
        let mut result = BudgetedString::new(leased.then_some(&self.execution_budget))?;
        // Unleased words retain substitution charges until consumed. Leased
        // words own their buffer charge, so temporary output charges end at copy.
        let mut substitution_leases = Vec::new();

        // Check the metadata once: many unquoted expansions before a quoted
        // suffix must not rescan the whole word for every output append.
        let has_part_quotes = word.part_quoted.iter().any(|q| *q);
        for (idx, part) in word.parts.iter().enumerate() {
            let part_quoted = if has_part_quotes {
                word.part_quoted.get(idx).copied().unwrap_or(false)
            } else {
                word.quoted
            };
            let keyed = self
                .prepare_part(part, part_quoted, true, in_pattern)
                .await?;
            match keyed.as_deref().unwrap_or(part) {
                WordPart::BadSubstitution(text) => {
                    return Err(self.report_error(&format!("{text}: bad substitution")));
                }
                WordPart::CompoundAssignment { .. } => {
                    // Only declaration builtins take `name=(...)`; elsewhere
                    // the text stands for itself.
                    let text = Word {
                        parts: vec![part.clone()],
                        quoted: false,
                        has_unquoted_glob: false,
                        part_quoted: Vec::new(),
                        raw: None,
                    }
                    .to_string();
                    result.try_push_str(&text)?;
                }
                WordPart::Literal(s) => {
                    self.append_literal_segment(
                        &mut result,
                        (word, idx, s),
                        part_quoted,
                        leased,
                        &mut substitution_leases,
                    )?;
                }
                WordPart::Variable(name) => {
                    if self.is_nounset() && !self.is_variable_set(name) {
                        self.nounset_error = Some(self.unbound_variable_diag(name));
                    }
                    if name == "*" && part_quoted {
                        let positional = self
                            .call_stack
                            .last()
                            .map(|f| f.positional.clone())
                            .unwrap_or_default();
                        let sep = self.star_separator();
                        Self::append_expansion_for_word(
                            &mut result,
                            word,
                            part_quoted,
                            &positional.join(&sep),
                        )?;
                    } else {
                        Self::append_expansion_for_word(
                            &mut result,
                            word,
                            part_quoted,
                            &self.expand_variable_cow(name),
                        )?;
                    }
                }
                WordPart::CommandSubstitution(commands) => {
                    // THREAT[TM-DOS-088]: Track substitution depth to prevent OOM.
                    if self.counters.push_subst(&self.limits).is_err() {
                        return Err(crate::error::Error::Execution(
                            "maximum command substitution depth exceeded".to_string(),
                        ));
                    }
                    // THREAT[TM-DOS-089]: Delegate to Box::pin-ed helper to
                    // prevent stack growth proportional to nesting depth.
                    let in_here_doc = std::mem::take(&mut self.in_here_doc);
                    // The word so far waits for the command.
                    let mut held = self.expanded_words();
                    if !leased {
                        held.add_bytes(result.len())?;
                    }
                    let trimmed = self.execute_cmd_subst(commands).await;
                    drop(held);
                    self.in_here_doc = in_here_doc;
                    let trimmed = trimmed?;
                    let output_bytes = if leased {
                        trimmed.capacity()
                    } else {
                        Self::expansion_appended_len(word, part_quoted, &trimmed)
                    };
                    let escapes = word.has_unquoted_glob && part_quoted;
                    if leased && !escapes && result.is_empty() {
                        // The word takes over the output and its charge.
                        result.try_push_owned(trimmed)?;
                        continue;
                    }
                    let output_lease = self.execution_budget.lease_bytes(output_bytes)?;
                    if escapes {
                        Self::append_expansion_for_word(&mut result, word, part_quoted, &trimmed)?;
                    } else {
                        result.try_push_owned(trimmed)?;
                    }
                    if !leased {
                        substitution_leases.push(output_lease);
                    }
                }
                WordPart::ArithmeticExpansion(expr) => {
                    let value = match self.eval_arith_source(expr).await? {
                        Some(value) => value,
                        None => self.try_evaluate_arithmetic_with_assign(expr),
                    }
                    .map_err(|msg| crate::error::Error::LineAbort(self.arith_diag("", &msg)))?;
                    Self::append_expansion_for_word(
                        &mut result,
                        word,
                        part_quoted,
                        &value.to_string(),
                    )?;
                }
                WordPart::Length(name) => {
                    let value = if let Some(bracket_pos) = name.find('[') {
                        let arr_name = &name[..bracket_pos];
                        // Search for ']' after '[' to avoid panic when malformed
                        // input has ']' before '[' (e.g. null-byte-laden fuzz input).
                        // The last one: an expanded key may hold a `]`.
                        let index_end = name[bracket_pos..]
                            .rfind(']')
                            .map(|i| bracket_pos + i)
                            .unwrap_or(name.len());
                        let start = (bracket_pos + 1).min(index_end);
                        let index_str = &name[start..index_end];
                        // `${#a[3]}` is 0 under `set -u` too, but a name
                        // that is not set at all is not.
                        let resolved = self.resolve_nameref(arr_name);
                        // bash reports it like a bad subscript: the line
                        // ends, the script goes on.
                        if self.is_nounset()
                            && !self.scoped.arrays.contains_key(resolved)
                            && !self.scoped.assoc_arrays.contains_key(resolved)
                            && !self.is_variable_set(arr_name)
                        {
                            return Err(crate::error::Error::LineAbort(
                                self.unbound_variable_diag(arr_name),
                            ));
                        }
                        self.expand_array_access_part(arr_name, index_str)
                    } else if name == "@" || name == "*" {
                        // `${#@}` / `${#*}` count the positional parameters.
                        result.try_push_str(&self.expand_variable("#"))?;
                        continue;
                    } else {
                        self.nounset_check_plain(name);
                        self.expand_variable(name)
                    };
                    result.try_push_str(&self.shell_length(&value).to_string())?;
                }
                WordPart::ParameterExpansion {
                    name,
                    operator,
                    operand,
                    colon_variant,
                } => {
                    if name.is_empty()
                        && !matches!(
                            operator,
                            ParameterOp::UseDefault
                                | ParameterOp::AssignDefault
                                | ParameterOp::UseReplacement
                                | ParameterOp::Error
                        )
                    {
                        self.nounset_error = Some(self.diag("${}: bad substitution\n"));
                        continue;
                    }

                    let suppress_nounset = matches!(
                        operator,
                        ParameterOp::UseDefault
                            | ParameterOp::AssignDefault
                            | ParameterOp::UseReplacement
                            | ParameterOp::Error
                    );

                    let (is_set, value) = self.resolve_param_expansion_name(name);
                    if !is_set {
                        self.warn_empty_assoc_key(name);
                    }

                    // `${1:=x}`, `${@=x}`: only variables can be assigned.
                    if matches!(operator, ParameterOp::AssignDefault)
                        && !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                        && (!is_set || (*colon_variant && value.is_empty()))
                    {
                        return Err(crate::error::Error::LineAbort(
                            self.diag(format!("${name}: cannot assign in this way\n")),
                        ));
                    }

                    // `${e[*]#x}` of an empty array is not an error (bash).
                    let whole_array = name.ends_with("[@]") || name.ends_with("[*]");
                    // Indexed @ and * select a list, not an assignment slot.
                    // For associative arrays they are valid literal keys.
                    if whole_array
                        && matches!(operator, ParameterOp::AssignDefault)
                        && (!is_set || (*colon_variant && value.is_empty()))
                        && !self
                            .scoped
                            .assoc_arrays
                            .contains_key(self.resolve_nameref(&name[..name.len() - 3]))
                    {
                        return Err(self.report_error(&format!("{name}: bad array subscript")));
                    }
                    if self.is_nounset() && !suppress_nounset && !is_set && !whole_array {
                        let shown = self.source_element_name(name);
                        self.nounset_error =
                            Some(self.diag(format!("{shown}: unbound variable\n")));
                    }

                    // Delegate to sync helper to avoid bloating the async state
                    // machine with Vec<String> locals (causes stack overflow at
                    // depth 32 in debug builds — see stack_overflow_regression_tests).
                    self.operand_outer_unquoted = !part_quoted;
                    self.operand_in_pattern = in_pattern && !part_quoted;
                    let colon_variant = self.star_colon_variant(
                        name,
                        &value,
                        *colon_variant,
                        self.operand_outer_unquoted,
                    );
                    let expanded = self.apply_param_op_maybe_per_element(
                        &value,
                        name,
                        operator,
                        operand,
                        colon_variant,
                        is_set,
                    );
                    self.operand_outer_unquoted = false;
                    Self::append_expansion_for_word(&mut result, word, part_quoted, &expanded)?;
                }
                WordPart::ArrayAccess { name, index } => {
                    let value = if arith_has_side_effect(index)
                        && !self.is_assoc_array(name)
                        && !self.scoped.namerefs.contains_key(name)
                    {
                        // `${a[b=2]}`: the subscript is evaluated once, with
                        // its assignments (bash).
                        let idx = self.evaluate_arithmetic_with_assign(index);
                        self.array_element(name, &idx.to_string())
                    } else {
                        self.array_element(name, index)
                    };
                    // `set -u` (#3168): an element that is not set is fatal,
                    // named with its subscript as written (`a[$i]`).
                    let value = match value {
                        Some(value) => value,
                        None => {
                            self.nounset_element(name, index);
                            String::new()
                        }
                    };
                    Self::append_expansion_for_word(&mut result, word, part_quoted, &value)?;
                }
                WordPart::ArrayIndices { name, star } => {
                    let keys = self.array_keys(name);
                    let sep = if *star {
                        self.star_separator()
                    } else {
                        " ".to_string()
                    };
                    Self::append_expansion_for_word(
                        &mut result,
                        word,
                        part_quoted,
                        &keys.join(&sep),
                    )?;
                }
                WordPart::Substring {
                    name,
                    offset,
                    length,
                } => {
                    self.nounset_check_plain(name);
                    let value = self
                        .substring_part(name, offset, length.as_deref())
                        .map_err(crate::error::Error::LineAbort)?;
                    Self::append_expansion_for_word(&mut result, word, part_quoted, &value)?;
                }
                WordPart::IndirectExpansion {
                    name,
                    operator,
                    operand,
                    colon_variant,
                } => {
                    let nameref_target = self.scoped.namerefs.get(name).cloned();
                    let is_nameref = nameref_target.is_some();

                    if is_nameref && operator.is_none() {
                        // Nameref without operator: ${!ref} is the name
                        // at the end of the nameref chain.
                        let target = self.resolve_nameref(name).to_string();
                        Self::append_expansion_for_word(&mut result, word, part_quoted, &target)?;
                    } else {
                        // Resolve the indirect target variable name
                        let resolved_name = if let Some(target) = nameref_target {
                            target
                        } else {
                            self.expand_variable(name)
                        };

                        if let Some(op) = operator {
                            // Indirect + operator: resolve indirect, then
                            // apply op to the target variable
                            let (is_set, value) = self.resolve_param_expansion_name(&resolved_name);
                            let expanded = self.apply_parameter_op(
                                &value,
                                &resolved_name,
                                op,
                                operand,
                                *colon_variant,
                                is_set,
                            );
                            Self::append_expansion_for_word(
                                &mut result,
                                word,
                                part_quoted,
                                &expanded,
                            )?;
                        } else {
                            // Plain indirect expansion (no operator)
                            if let Some(arr) = self.scoped.arrays.get(&resolved_name) {
                                if let Some(first) = arr.get(&0) {
                                    Self::append_expansion_for_word(
                                        &mut result,
                                        word,
                                        part_quoted,
                                        first,
                                    )?;
                                }
                            } else {
                                let value = self.expand_variable(&resolved_name);
                                Self::append_expansion_for_word(
                                    &mut result,
                                    word,
                                    part_quoted,
                                    &value,
                                )?;
                            }
                        }
                    }
                }
                WordPart::IndirectSuffix { name, suffix } => {
                    // Rewritten by `desugar_indirect` before this loop.
                    return Err(
                        self.report_error(&format!("${{!{name}{suffix}}}: bad substitution"))
                    );
                }
                WordPart::PrefixMatch { prefix, star } => {
                    let names = self.prefix_names(prefix);
                    let sep = if *star {
                        self.star_separator()
                    } else {
                        " ".to_string()
                    };
                    Self::append_expansion_for_word(
                        &mut result,
                        word,
                        part_quoted,
                        &names.join(&sep),
                    )?;
                }
                WordPart::ArrayLength(name) => {
                    let resolved = self.resolve_nameref(name);
                    let len = if let Some(arr) = self.scoped.assoc_arrays.get(resolved) {
                        arr.len()
                    } else if let Some(arr) = self.scoped.arrays.get(resolved) {
                        arr.len()
                    } else {
                        usize::from(self.scalar_value(resolved).is_some())
                    };
                    result.try_push_str(&len.to_string())?;
                }
                WordPart::ProcessSubstitution { commands, is_input } => {
                    let expanded = self
                        .expand_process_substitution(commands, *is_input)
                        .await?;
                    Self::append_expansion_for_word(&mut result, word, part_quoted, &expanded)?;
                }
                WordPart::Transformation { name, operator } => {
                    let value = match prompts.as_mut().and_then(Vec::pop) {
                        Some(decoded) if *operator == 'P' => decoded,
                        _ => self.transformation_part(name, *operator),
                    };
                    Self::append_expansion_for_word(&mut result, word, part_quoted, &value)?;
                }
            }
        }

        self.check_cancelled()?;
        Ok(result)
    }

    fn has_prompt_part(word: &Word) -> bool {
        word.parts
            .iter()
            .any(|p| matches!(p, WordPart::Transformation { operator: 'P', .. }))
    }

    /// Slow path of `expand_word_inner`: indirect parts (`${!r...}`) are
    /// desugared, and `${x@P}` values are decoded and expanded before the
    /// word's own pass. `None`: no indirect rewrite and no prompt part, so
    /// the caller expands `word` as is.
    #[inline(never)]
    fn expand_word_special<'a>(
        &'a mut self,
        word: &'a Word,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<String>>> + Send + 'a>>
    {
        Box::pin(async move {
            let desugared = if Self::has_indirect_part(word) {
                Box::pin(self.desugar_indirect(word)).await?
            } else {
                None
            };
            let target = desugared.as_ref().unwrap_or(word);
            if !Self::has_prompt_part(target) {
                return match desugared {
                    Some(d) => Ok(Some(self.expand_word_inner(&d, None).await?)),
                    None => Ok(None),
                };
            }
            if desugared.is_some() && Self::has_indirect_part(target) {
                // Another rewrite round first, as the plain path recurses.
                return Ok(Some(self.expand_word_inner(target, None).await?));
            }
            // A computed key is expanded here, once: the pass below finds it done.
            let mut target = std::borrow::Cow::Borrowed(target);
            let mut values = Vec::new();
            for idx in 0..target.parts.len() {
                if !matches!(
                    target.parts[idx],
                    WordPart::Transformation { operator: 'P', .. }
                ) {
                    continue;
                }
                let prepared = self
                    .prepare_part(&target.parts[idx], false, true, false)
                    .await?;
                if let Some(part) = prepared {
                    target.to_mut().parts[idx] = *part;
                }
                if let WordPart::Transformation { name, .. } = &target.parts[idx] {
                    values.push(self.prompt_transformation(name).await?);
                }
            }
            values.reverse();
            Ok(Some(self.expand_word_inner(&target, Some(values)).await?))
        })
    }

    /// `${v@P}`: the value decoded and expanded as a prompt string (not per
    /// element for `@`/`*`/`a[@]`, which keep their plain values).
    #[inline(never)]
    fn prompt_transformation<'a>(
        &'a mut self,
        name: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let value = self.transformation_part(name, 'P');
            if matches!(name, "@" | "*") || name.ends_with("[@]") || name.ends_with("[*]") {
                return Ok(value);
            }
            self.expand_prompt_string(value).await
        })
    }

    /// Array name and key when `part` reads one associative array element
    /// whose key takes a full word expansion (`$((i+1))`, `${w,,}`,
    /// `$(cmd)`, `$a.$b`); the lookup itself resolves the simpler ones.
    fn assoc_key_to_expand<'p>(&self, part: &'p WordPart) -> Option<(&'p str, &'p str)> {
        let (name, key) = Self::part_element(part)?;
        (Self::key_needs_word_expansion(key) && self.is_assoc_array(self.resolve_nameref(name)))
            .then_some((name, key))
    }

    /// Array name and subscript of a part that reads `name[subscript]`.
    fn part_element(part: &WordPart) -> Option<(&str, &str)> {
        match part {
            WordPart::ArrayAccess { name, index } => Some((name.as_str(), index.as_str())),
            WordPart::Length(name)
            | WordPart::ParameterExpansion { name, .. }
            | WordPart::Substring { name, .. }
            | WordPart::Transformation { name, .. } => {
                let (name, rest) = name.split_once('[')?;
                Some((name, rest.strip_suffix(']')?))
            }
            _ => None,
        }
    }

    /// Replace the subscript of a part that reads `array[...]`.
    fn set_part_key(part: &mut WordPart, array: &str, key: &str) {
        match part {
            WordPart::ArrayAccess { index, .. } => *index = key.to_string(),
            WordPart::Length(name)
            | WordPart::ParameterExpansion { name, .. }
            | WordPart::Substring { name, .. }
            | WordPart::Transformation { name, .. } => *name = format!("{array}[{key}]"),
            _ => {}
        }
    }

    /// Whether `key` holds an expansion beyond a lone `$name`, `${name}` or
    /// `"$name"`. Escaped characters do not count, so a rewritten key
    /// (see [`Self::prepare_part`]) is never expanded again.
    fn key_needs_word_expansion(key: &str) -> bool {
        let mut chars = key.chars();
        let mut expands = false;
        let mut in_dq = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => in_dq = !in_dq,
                // Plain text inside `"..."`, unlike outside.
                '\'' | '\\' if in_dq => return true,
                '\\' => {
                    chars.next();
                }
                '$' | '`' => {
                    expands = true;
                    break;
                }
                _ => {}
            }
        }
        if !expands {
            return false;
        }
        let bare = key
            .strip_prefix('"')
            .and_then(|k| k.strip_suffix('"'))
            .unwrap_or(key);
        let name = bare.strip_prefix('$').map(|n| {
            n.strip_prefix('{')
                .and_then(|n| n.strip_suffix('}'))
                .unwrap_or(n)
        });
        !name.is_some_and(|n| {
            !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    }

    /// `part` with what it holds inside its own text expanded, or `None` when
    /// the plain lookup can take the part as written.
    ///
    /// One expander: a key, subscript, offset or operand is itself a word or
    /// arithmetic, so each is expanded here by [`Self::expand_word`] before
    /// the part is read. The sync readers below then only see literal text,
    /// numbers and prepared operands; they never grow an expander of their
    /// own (#3221).
    ///
    /// - An associative key comes back with every character
    ///   backslash-escaped, so `@` or `$x` keeps its meaning as data.
    /// - A subscript or offset comes back as its number.
    /// - An operand comes back as the name of an entry in
    ///   `prepared_operands`, only when the operator uses it.
    ///
    /// All three are left alone by a second call. `whole` is false where the
    /// caller makes fields of the operand itself; then only element-wise
    /// operators have theirs prepared.
    async fn prepare_part(
        &mut self,
        part: &WordPart,
        quoted: bool,
        whole: bool,
        in_pattern: bool,
    ) -> Result<Option<Box<WordPart>>> {
        if self.assoc_key_to_expand(part).is_none()
            && !self.part_has_arith_words(part)
            && !self.part_has_operand_words(part, whole)
        {
            return Ok(None);
        }
        // Boxed: keeps the expansion frames small (TM-DOS-089).
        Box::pin(self.rewrite_part(part, quoted, whole, in_pattern)).await
    }

    /// Whether a subscript, offset or length of `part` needs word expansion
    /// before it is evaluated.
    fn part_has_arith_words(&self, part: &WordPart) -> bool {
        if let WordPart::Substring { offset, length, .. } = part
            && (self.arith_needs_words(offset)
                || length.as_deref().is_some_and(|l| self.arith_needs_words(l)))
        {
            return true;
        }
        Self::part_element(part).is_some_and(|(name, key)| {
            key.contains(['$', '`'])
                && !self.is_assoc_array(self.resolve_nameref(name))
                && self.arith_needs_words(key)
        })
    }

    fn part_has_operand_words(&self, part: &WordPart, whole: bool) -> bool {
        let WordPart::ParameterExpansion {
            name,
            operator,
            operand,
            colon_variant,
        } = part
        else {
            return false;
        };
        if !whole && !Self::is_elementwise_op(operator) {
            return false;
        }
        let expands = |text: &str| {
            text.contains("${") || text.contains("$(") || (self.is_nounset() && text.contains('$'))
        };
        match operator {
            ParameterOp::ReplaceFirst {
                pattern,
                replacement,
            }
            | ParameterOp::ReplaceAll {
                pattern,
                replacement,
            } => expands(pattern) || expands(replacement),
            _ if !expands(operand) => false,
            // An unused default never runs.
            ParameterOp::UseDefault
            | ParameterOp::AssignDefault
            | ParameterOp::Error
            | ParameterOp::UseReplacement => {
                let (is_set, value) = self.resolve_param_expansion_name(name);
                let unset_or_null = !is_set || (*colon_variant && value.is_empty());
                matches!(operator, ParameterOp::UseReplacement) != unset_or_null
            }
            _ => true,
        }
    }

    async fn rewrite_part(
        &mut self,
        part: &WordPart,
        quoted: bool,
        whole: bool,
        in_pattern: bool,
    ) -> Result<Option<Box<WordPart>>> {
        // THREAT[TM-DOS-022]: a key or operand may hold another one; each
        // level re-parses its text, so the nesting is capped.
        if self.operand_expand_depth >= self.max_operand_expand_depth() {
            return Err(crate::error::Error::LineAbort(
                self.diag("maximum parameter expansion nesting depth exceeded\n"),
            ));
        }
        self.operand_expand_depth += 1;
        let rewritten = self
            .rewrite_part_inner(part, quoted, whole, in_pattern)
            .await;
        self.operand_expand_depth -= 1;
        rewritten.map(|part| Some(Box::new(part)))
    }

    async fn rewrite_part_inner(
        &mut self,
        part: &WordPart,
        quoted: bool,
        whole: bool,
        in_pattern: bool,
    ) -> Result<WordPart> {
        let mut out = part.clone();
        if let Some((array, key)) = Self::part_element(part) {
            let index = if self.assoc_key_to_expand(part).is_some() {
                self.execution_budget.consume_work(key.len() as u64)?;
                let key = self.expand_source_assoc_key(key).await?;
                Some(escape_assoc_key(&key))
            } else if !self.is_assoc_array(self.resolve_nameref(array)) {
                self.arith_source_number(key).await?
            } else {
                None
            };
            if let Some(index) = index {
                let element = format!("{array}[{index}]");
                self.expanded_element = Some((element, format!("{array}[{key}]")));
                Self::set_part_key(&mut out, array, &index);
            }
        }
        let expands_operand = self.part_has_operand_words(&out, whole);
        match &mut out {
            WordPart::Substring { offset, length, .. } => {
                if let Some(number) = self.arith_source_number(offset).await? {
                    *offset = number;
                }
                if let Some(length) = length
                    && let Some(number) = self.arith_source_number(length).await?
                {
                    *length = number;
                }
            }
            WordPart::ParameterExpansion {
                operator, operand, ..
            } if expands_operand => {
                let mut prepared = Vec::new();
                // bash reads patterns and replacements as unquoted text, also
                // inside an outer `"..."`.
                match operator {
                    ParameterOp::ReplaceFirst {
                        pattern,
                        replacement,
                    }
                    | ParameterOp::ReplaceAll {
                        pattern,
                        replacement,
                    } => {
                        // The anchor stays in the text, for `expand_replace_pattern`.
                        let anchor = usize::from(pattern.starts_with(['#', '%']));
                        let raw = Self::single_quotes_as_quoted(&pattern[anchor..]).into_owned();
                        self.pattern_word = true;
                        let reference = self.prepare_operand(&raw, false, &mut prepared).await?;
                        pattern.replace_range(anchor.., &reference);
                        let raw = Self::single_quotes_as_quoted(replacement).into_owned();
                        *replacement = self.prepare_operand(&raw, false, &mut prepared).await?;
                    }
                    ParameterOp::UseDefault
                    | ParameterOp::AssignDefault
                    | ParameterOp::Error
                    | ParameterOp::UseReplacement => {
                        let raw = Self::default_operand(operand, !quoted).into_owned();
                        self.pattern_word = in_pattern && !quoted;
                        *operand = self.prepare_operand(&raw, quoted, &mut prepared).await?;
                    }
                    _ => {
                        let raw = Self::single_quotes_as_quoted(operand).into_owned();
                        self.pattern_word = true;
                        *operand = self.prepare_operand(&raw, false, &mut prepared).await?;
                    }
                }
                // Set last: expanding an operand may prepare others.
                self.prepared_operands = prepared;
            }
            _ => {}
        }
        Ok(out)
    }

    /// Parse one operand, expand every expansion in it as a word of its own,
    /// and add it to `prepared`. Returns the text that names the entry.
    async fn prepare_operand(
        &mut self,
        operand: &str,
        quoted: bool,
        prepared: &mut Vec<PreparedOperand>,
    ) -> Result<String> {
        // A default in a `case` pattern: what it holds is pattern text too.
        let in_pattern = std::mem::take(&mut self.pattern_word);
        if operand.is_empty() {
            return Ok(String::new());
        }
        self.execution_budget.consume_work(operand.len() as u64)?;
        let (word, quote_mark, force_quoted) = self.parse_marked_operand_checked(operand)?;
        let mut parts = Vec::with_capacity(word.parts.len());
        let mut leases = Vec::new();
        let mut in_marked = false;
        for part in word.parts {
            if let WordPart::Literal(text) = part {
                let marks = quote_mark.map_or(0, |m| text.matches(m).count());
                in_marked ^= marks % 2 == 1;
                parts.push(OperandPart::Literal(text));
                continue;
            }
            let single = Word {
                parts: vec![part],
                quoted: quoted || in_marked || force_quoted,
                has_unquoted_glob: false,
                part_quoted: Vec::new(),
                raw: None,
            };
            self.pattern_word = in_pattern && !single.quoted;
            let value = self.expand_word(&single).await;
            self.pattern_word = false;
            let value = value?;
            leases.push(self.execution_budget.lease_bytes(value.len())?);
            parts.push(OperandPart::Value(value));
        }
        self.operand_serial = self.operand_serial.wrapping_add(1);
        let name = format!("\u{1}operand:{}", self.operand_serial);
        prepared.push(PreparedOperand {
            name: name.clone(),
            parts: Arc::new(parts),
            quote_mark,
            force_quoted,
            _leases: leases,
        });
        Ok(name)
    }

    /// Whether arithmetic text from the script holds more than the sync
    /// evaluator's `$name`, `${name}` and `$1`: any other expansion, or an
    /// associative key that is not plain text.
    pub(super) fn arith_needs_words(&self, expr: &str) -> bool {
        if expr.contains('`') || expr.contains("$(") {
            return true;
        }
        Self::has_braced_operator(expr)
            || (!self.scoped.assoc_arrays.is_empty()
                && expr.contains('[')
                && expr.contains(['$', '\'', '"', '\\']))
    }

    /// `${...}` that holds more than a name.
    fn has_braced_operator(text: &str) -> bool {
        text.split("${").skip(1).any(|rest| {
            let name = rest.split_once('}').map_or(rest, |(name, _)| name);
            !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    }

    /// Whether an associative key in `expr` holds such an expansion.
    pub(super) fn arith_has_word_key(&self, expr: &str) -> bool {
        !self.scoped.assoc_arrays.is_empty()
            && expr.len() <= Self::MAX_ARITHMETIC_EXPANSION_BYTES
            && expr.match_indices('[').any(|(open, _)| {
                let name = expr[..open]
                    .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .map_or(&expr[..open], |at| &expr[at + 1..open]);
                self.is_assoc_array(self.resolve_nameref(name))
                    && crate::parser::parameter_subscript_end(expr, open)
                        .is_some_and(|end| Self::has_braced_operator(&expr[open..end]))
            })
    }

    /// Evaluate arithmetic that is the script's own text, or `None` when
    /// [`Self::arith_needs_words`] says that the sync evaluator can take it.
    /// Expansions run once, as words; the values they give are never expanded
    /// again (L-ARITH-001). Never pass a value here.
    pub(super) async fn eval_arith_source(
        &mut self,
        expr: &str,
    ) -> Result<Option<std::result::Result<i64, String>>> {
        if !self.arith_needs_words(expr) {
            return Ok(None);
        }
        // Boxed: keeps the callers' frames small (TM-DOS-089).
        let text = Box::pin(self.expand_arith_source(expr)).await?;
        let (value, writes) = self.arith_eval_unexpanded(&text);
        if let Err(refused) = self.apply_arith_writes(writes) {
            return Ok(Some(Err(refused)));
        }
        Ok(Some(value.map_err(|m| {
            format!("{}: {m}", arithmetic::diag_echo(text.trim()))
        })))
    }

    /// [`Self::eval_arith_source`] as text for a sync reader: the number, 0
    /// after an error (which ends the line).
    pub(super) async fn arith_source_number(&mut self, expr: &str) -> Result<Option<String>> {
        Ok(match self.eval_arith_source(expr).await? {
            None => None,
            Some(Ok(value)) => Some(value.to_string()),
            Some(Err(message)) => {
                self.record_arith_error(message);
                Some("0".to_string())
            }
        })
    }

    pub(super) async fn expand_arith_source(&mut self, expr: &str) -> Result<String> {
        // THREAT[TM-DOS-022]: `$((...))` and `${...}` nest through here.
        if self.operand_expand_depth >= self.max_operand_expand_depth() {
            return Err(crate::error::Error::LineAbort(
                self.arith_diag("", "expression recursion level exceeded"),
            ));
        }
        self.execution_budget.consume_work(expr.len() as u64)?;
        self.operand_expand_depth += 1;
        let expanded = self.expand_arith_source_inner(expr).await;
        self.operand_expand_depth -= 1;
        let expanded = expanded?;
        if expanded.len() > Self::MAX_ARITHMETIC_EXPANSION_BYTES {
            return Err(crate::error::Error::LineAbort(
                self.arith_diag("", "expression too long"),
            ));
        }
        Ok(expanded)
    }

    async fn expand_arith_source_inner(&mut self, expr: &str) -> Result<String> {
        let expr = &*crate::parser::dollar_brackets_to_parens(expr);
        let mut out = String::with_capacity(expr.len());
        // THREAT[TM-DOS-115]: a value is charged while it is part of `out`.
        let mut leases = Vec::new();
        let mut at = 0;
        while let Some(c) = expr[at..].chars().next() {
            if c.is_ascii_alphabetic() || c == '_' {
                let len = expr[at..]
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(expr.len() - at);
                let name = &expr[at..at + len];
                out.push_str(name);
                at += len;
                let open = at + (expr[at..].len() - expr[at..].trim_start().len());
                if !expr[open..].starts_with('[')
                    || !self.is_assoc_array(self.resolve_nameref(name))
                {
                    continue;
                }
                // Charged per scan: `c[c[c[` never closes.
                self.execution_budget
                    .consume_work((expr.len() - open) as u64)?;
                if let Some(end) = crate::parser::parameter_subscript_end(expr, open) {
                    let key = &expr[open + 1..end - 1];
                    if key.contains(['$', '`', '\'', '"', '\\']) {
                        let key = self.expand_source_assoc_key(key).await?;
                        leases.push(self.execution_budget.lease_bytes(2 * key.len())?);
                        out.push('[');
                        out.push_str(&escape_assoc_key(&key));
                        out.push(']');
                    } else {
                        out.push_str(&expr[open..end]);
                    }
                    at = end;
                }
            } else if c == '$' || c == '`' {
                let len = crate::parser::expansion_len(&expr[at..]);
                let source = &expr[at..at + len];
                at += len;
                if source == "$" {
                    out.push('$');
                    continue;
                }
                let word = self.arith_expansion_word(source)?;
                let value = self.expand_word(&word).await?;
                leases.push(self.execution_budget.lease_bytes(value.len())?);
                out.push_str(&value);
            } else {
                // Double quotes are dropped: `"$x"` is `$x`.
                if c != '"' {
                    out.push(c);
                }
                at += c.len_utf8();
            }
        }
        Ok(out)
    }

    /// One `$...` or `` `...` `` inside arithmetic as a quoted word.
    fn arith_expansion_word(&self, source: &str) -> Result<Word> {
        let parts = match source.strip_prefix('`') {
            Some(body) => {
                let mut command = String::new();
                crate::parser::read_backtick_body(body.chars(), false, &mut command);
                let commands = self.parse_shell_text(&command)?.commands;
                vec![WordPart::CommandSubstitution(commands)]
            }
            None => {
                Parser::parse_word_string_checked(
                    source,
                    self.limits.max_ast_depth,
                    self.limits.max_parser_operations,
                    self.execution_budget.clone(),
                )?
                .parts
            }
        };
        Ok(Word {
            parts,
            quoted: true,
            has_unquoted_glob: false,
            part_quoted: Vec::new(),
            raw: None,
        })
    }

    /// `c[key]` as the script wrote it, for diagnostics: undoes the rewrite
    /// of [`Self::prepare_part`].
    fn source_element_name<'n>(&'n self, name: &'n str) -> &'n str {
        match &self.expanded_element {
            Some((expanded, source)) if expanded == name => source,
            _ => name,
        }
    }

    /// `${c[$empty]:-d}`: bash reports the empty key and goes on.
    #[inline(never)]
    fn warn_empty_assoc_key(&self, element: &str) {
        if let Some((array, key)) = element.split_once('[')
            && self.is_assoc_array(self.resolve_nameref(array))
            && let Some(key) = key.strip_suffix(']')
            && self.expand_variable_or_literal(key).is_empty()
        {
            self.warn_bad_subscript(array);
        }
    }

    /// `set -u`: `${#v}` / `${v:1}` of an unset name is fatal, and so is
    /// `${a[3]:1}` of an element that is not set (#3168).
    #[inline(never)]
    fn nounset_check_plain(&mut self, name: &str) {
        if !self.is_nounset() || self.nounset_error.is_some() || matches!(name, "@" | "*") {
            return;
        }
        if let Some(bracket) = name.find('[')
            && name.ends_with(']')
        {
            let index = &name[bracket + 1..name.len() - 1];
            if !matches!(index, "@" | "*") && !self.resolve_param_expansion_name(name).0 {
                self.nounset_element(&name[..bracket], index);
            }
            return;
        }
        if !self.is_variable_set(name) {
            self.nounset_error = Some(self.unbound_variable_diag(name));
        }
    }

    /// `set -u` for an element that is not set: `a[3]: unbound variable`.
    fn nounset_element(&mut self, name: &str, index: &str) {
        if self.is_nounset() && self.nounset_error.is_none() && !matches!(index, "@" | "*") {
            let name = format!("{name}[{index}]");
            let shown = self.source_element_name(&name);
            self.nounset_error = Some(self.diag(format!("{shown}: unbound variable\n")));
        }
    }

    /// `${v@op}`. Kept out of `expand_word_inner` so its temporaries stay off
    /// that hot frame.
    #[inline(never)]
    fn transformation_part(&mut self, name: &str, operator: char) -> String {
        self.nounset_check_plain(name);
        self.apply_transformation(name, operator)
    }

    /// Unquoted `${*:-x}` / `${a[*]:-x}` test the words joined with a space,
    /// not IFS: `("" "")` is not null even with IFS empty. Returns the colon
    /// flag to apply.
    #[inline(never)]
    fn star_colon_variant(&self, name: &str, value: &str, colon: bool, unquoted: bool) -> bool {
        colon
            && !(unquoted
                && value.is_empty()
                && (name == "*" || name.ends_with("[*]"))
                && self
                    .resolve_param_expansion_elements(name)
                    .is_some_and(|e| e.len() > 1))
    }

    /// Whether part `idx` of `word` is quoted. Per-part flags count only
    /// in a mixed word (some part quoted); otherwise the word's own
    /// quoting applies to every part.
    pub(crate) fn part_is_quoted(word: &Word, idx: usize) -> bool {
        if word.part_quoted.iter().any(|q| *q) {
            word.part_quoted.get(idx).copied().unwrap_or(false)
        } else {
            word.quoted
        }
    }

    /// Directory for the tilde prefix `~name`: `~` is `$HOME`, `~+` `$PWD`,
    /// `~-` `$OLDPWD`; `~root` and `~<sandbox user>` are the fixed homes.
    /// `None` keeps the text literal (unknown user, unset `OLDPWD`).
    /// Append one literal segment, tilde-expanding when unquoted and eligible.
    /// Tilde expansion (`~`, `~/x`, `x=~:~`) runs during substitution: `~`
    /// only expands at the start of the word or after `:`/`=` in an
    /// assignment-like prefix. Quoted literals keep their tilde.
    ///
    /// Split out of `expand_word_buffer` so the per-level poll frame holds no
    /// `BudgetedString` temporaries: every `$(...)` nesting level awaits
    /// through that future, and heavy arm locals abort depth-32 under
    /// coverage instrumentation (cf. #1089).
    fn append_literal_segment(
        &self,
        result: &mut BudgetedString,
        segment: (&Word, usize, &str),
        part_quoted: bool,
        leased: bool,
        substitution_leases: &mut Vec<crate::limits::ExecutionBudgetLease>,
    ) -> std::result::Result<(), crate::limits::LimitExceeded> {
        // Small error type on purpose: every fallible op in here already
        // reports LimitExceeded, and a lean Result keeps the caller's hot
        // poll frame small. The caller converts to the shared Error once,
        // outside this path (same Error::from(LimitExceeded) as `?` uses).
        let (word, idx, s) = segment;
        let expanded = if !part_quoted && s.contains('~') {
            self.tilde_expand_word_literal(word, idx, s)?
        } else {
            None
        };
        if let Some(expanded) = expanded {
            let tilde_lease = self.execution_budget.lease_bytes(expanded.len())?;
            result.try_push_str(&expanded)?;
            if !leased {
                substitution_leases.push(tilde_lease);
            }
        } else {
            result.try_push_str(s)?;
        }
        Ok(())
    }

    fn tilde_dir(&self, prefix: &str) -> Option<std::borrow::Cow<'_, str>> {
        use std::borrow::Cow;
        let lookup = |name: &str| {
            self.scoped
                .variables
                .get(name)
                .or_else(|| self.env.get(name))
                .map(|value| Cow::Borrowed(value.as_str()))
        };
        match prefix {
            "" => Some(
                self.env
                    .get("HOME")
                    .or_else(|| self.scoped.variables.get("HOME"))
                    .map(|value| Cow::Borrowed(value.as_str()))
                    .unwrap_or_else(|| Cow::Owned(format!("/home/{}", self.tilde_user))),
            ),
            "+" => {
                Some(lookup("PWD").unwrap_or_else(|| Cow::Owned(self.cwd.display().to_string())))
            }
            "-" => lookup("OLDPWD"),
            "root" => Some(Cow::Borrowed("/root")),
            user if user == &*self.tilde_user => Some(Cow::Owned(format!("/home/{user}"))),
            _ => None,
        }
    }

    /// Tilde-expand the eligible `~` positions of unquoted literal `s`:
    /// `starts` lists the byte offsets where a tilde prefix may begin (word
    /// start, after an assignment's `=`); with `after_colons`, every `:` at
    /// or after the first start also begins one. A prefix ends at `/` or
    /// `:`; one that runs to the end of `s` while more of the word follows
    /// (`~"x"`, `~$v`) is not a tilde prefix. `None` when nothing changed.
    fn tilde_expand_literal(
        &self,
        s: &str,
        starts: &[usize],
        after_colons: bool,
        word_continues: bool,
    ) -> std::result::Result<Option<BudgetedString>, crate::limits::LimitExceeded> {
        let Some(&first) = starts.first() else {
            return Ok(None);
        };
        // THREAT[TM-DOS-134]: directory length times prefix count is untrusted.
        // Reserve before allocation; copying bytes also polls deadline/cancellation.
        self.execution_budget.consume_work(s.len() as u64)?;
        let mut out = BudgetedString::new(Some(&self.execution_budget))?;
        let mut copied = 0;
        let mut pos = first;
        let bytes = s.as_bytes();
        while pos < s.len() {
            if pos.is_multiple_of(1_024) {
                self.execution_budget.check()?;
            }
            let eligible =
                starts.contains(&pos) || (after_colons && pos > first && bytes[pos - 1] == b':');
            if eligible && bytes[pos] == b'~' {
                let end = s[pos + 1..]
                    .find(['/', ':'])
                    .map(|i| pos + 1 + i)
                    .unwrap_or(s.len());
                if (end < s.len() || !word_continues)
                    && let Some(dir) = self.tilde_dir(&s[pos + 1..end])
                {
                    self.execution_budget.consume_work((pos - copied) as u64)?;
                    self.execution_budget.consume_work(dir.len() as u64)?;
                    out.try_push_str(&s[copied..pos])?;
                    out.try_push_str(&dir)?;
                    copied = end;
                    pos = end;
                    continue;
                }
            }
            pos += 1;
        }
        if copied == 0 {
            return Ok(None);
        }
        self.execution_budget
            .consume_work((s.len() - copied) as u64)?;
        out.try_push_str(&s[copied..])?;
        Ok(Some(out))
    }

    /// Tilde expansion for literal part `idx` of `word`: a leading `~`, and
    /// in a word that looks like an assignment (`x=~:~`, as an argument to
    /// `echo` or `local`) the `~` after its `=` and after each `:`.
    fn tilde_expand_word_literal(
        &self,
        word: &Word,
        idx: usize,
        s: &str,
    ) -> std::result::Result<Option<BudgetedString>, crate::limits::LimitExceeded> {
        let word_continues = idx + 1 < word.parts.len();
        let assign_eq = match word.parts.first() {
            Some(WordPart::Literal(first)) if Self::is_assignment_prefix(first) => first.find('='),
            _ => None,
        };
        if idx == 0 {
            let mut starts = vec![0];
            if let Some(eq) = assign_eq {
                starts.push(eq + 1);
            }
            return self.tilde_expand_literal(s, &starts, assign_eq.is_some(), word_continues);
        }
        if assign_eq.is_none() {
            return Ok(None);
        }
        // Only `:` inside this part can start a prefix here.
        let Some(colon) = s.find(':') else {
            return Ok(None);
        };
        self.tilde_expand_literal(s, &[colon + 1], true, word_continues)
    }

    /// An assignment value (`x=~`, `PATH=~/bin:~root/bin`, `a[0]=b:~`) with
    /// its tildes resolved: a leading `~` and the `~` after each `:` of an
    /// unquoted literal. Literals holding a `~` become quoted, so later
    /// expansion leaves them alone.
    /// A `${v-word}` operand with each unquoted `~` after a `:` replaced
    /// by its directory.
    fn tilde_operand_after_colons(&self, operand: &str) -> Option<String> {
        let b = operand.as_bytes();
        let mut out = String::new();
        let mut copied = 0;
        let mut quote: Option<u8> = None;
        let mut changed = false;
        let mut i = 0;
        while i < b.len() {
            match (quote, b[i]) {
                (None, b'\\') => i += 1,
                (None, q @ (b'\'' | b'"')) => quote = Some(q),
                (Some(q), c) if c == q => quote = None,
                (None, b':') if b.get(i + 1) == Some(&b'~') => {
                    let start = i + 2;
                    let end = operand[start..]
                        .find(['/', ':', '}', '$', '\'', '"'])
                        .map_or(operand.len(), |k| start + k);
                    // The operand is re-read as a word: a directory that
                    // would read differently there keeps its `~`.
                    if matches!(b.get(end), None | Some(b'/' | b':'))
                        && let Some(dir) = self.tilde_dir(&operand[start..end])
                        && !dir.contains(['$', '`', '\\', '\'', '"', '*', '?', '[', '}'])
                    {
                        out.push_str(&operand[copied..=i]);
                        out.push_str(&dir);
                        copied = end;
                        changed = true;
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        changed.then(|| {
            out.push_str(&operand[copied..]);
            out
        })
    }

    pub(super) fn tilde_assignment_value<'w>(
        &self,
        word: &'w Word,
    ) -> Result<(
        std::borrow::Cow<'w, Word>,
        Vec<crate::limits::ExecutionBudgetLease>,
    )> {
        use std::borrow::Cow;
        let quoted_at = |i: usize| Self::part_is_quoted(word, i);
        let has_tilde = word.parts.iter().enumerate().any(|(i, p)| match p {
            WordPart::Literal(s) => !quoted_at(i) && s.contains('~'),
            WordPart::ParameterExpansion { operand, .. } => !quoted_at(i) && operand.contains(":~"),
            _ => false,
        });
        if !has_tilde {
            return Ok((Cow::Borrowed(word), Vec::new()));
        }
        let mut leases = Vec::new();
        let mut out = word.clone();
        out.part_quoted = (0..word.parts.len()).map(quoted_at).collect();
        let n = word.parts.len();
        for (i, part) in word.parts.iter().enumerate() {
            if let WordPart::ParameterExpansion {
                name,
                operator:
                    op @ (ParameterOp::UseDefault
                    | ParameterOp::AssignDefault
                    | ParameterOp::UseReplacement),
                operand,
                colon_variant,
            } = part
                && !quoted_at(i)
                && let Some(expanded) = self.tilde_operand_after_colons(operand)
            {
                // `x=${undef-~:~}`: the operand of an assignment value
                // expands `~` after each `:` too.
                // THREAT[TM-DOS-134]: budget the rebuilt operand the
                // declaration retains across expansion.
                leases.push(self.execution_budget.lease_bytes(expanded.len())?);
                out.parts[i] = WordPart::ParameterExpansion {
                    name: name.clone(),
                    operator: op.clone(),
                    operand: expanded,
                    colon_variant: *colon_variant,
                };
                continue;
            }
            let WordPart::Literal(s) = part else {
                continue;
            };
            if quoted_at(i) || !s.contains('~') {
                continue;
            }
            // A part after the first starts a prefix only after a `:` that
            // ends the previous literal.
            let mut starts = Vec::new();
            if i == 0
                || matches!(&word.parts[i - 1], WordPart::Literal(p) if !quoted_at(i - 1) && p.ends_with(':'))
            {
                starts.push(0);
            }
            if let Some(c) = s.find(':') {
                starts.push(c + 1);
            }
            starts.shared_sort();
            if let Some(expanded) = self.tilde_expand_literal(s, &starts, true, i + 1 < n)? {
                // The preprocessed literal and expand_word's copy coexist.
                leases.push(self.execution_budget.lease_bytes(expanded.len())?);
                let (expanded, lease) = expanded.into_parts();
                leases.extend(lease);
                out.parts[i] = WordPart::Literal(expanded);
            }
            // Done with this part's tildes (`x=a=~` keeps its `~`).
            out.part_quoted[i] = true;
        }
        Ok((Cow::Owned(out), leases))
    }

    /// [`Self::expand_word_to_fields`] for a word whose fields are globbed
    /// next, plus whether a backslash in them quotes the next character: it
    /// does for a word with quoted text (`"$x"*`), and for one whose operand
    /// has some (`${v:-"*"}`), so that text matches literally.
    pub(super) async fn expand_word_to_glob_fields(
        &mut self,
        word: &Word,
    ) -> Result<(Vec<String>, bool)> {
        self.fields_for_glob = true;
        self.glob_fields_escaped = false;
        let fields = self.expand_word_to_fields(word).await;
        self.fields_for_glob = false;
        let escaped = std::mem::take(&mut self.glob_fields_escaped);
        Ok((fields?, escaped || word.quoted && word.has_unquoted_glob))
    }

    /// Expand a word to multiple fields (for array iteration and command args)
    /// Returns Vec<String> where array expansions like "${arr[@]}" produce multiple fields.
    /// "${arr[*]}" in quoted context joins elements into a single field (bash behavior).
    /// Boxed because nested command substitution repeatedly enters this helper through
    /// `expand_command_args`, and its special-parameter/array handling still inflated
    /// the recursive poll path enough to trip smaller stacks.
    pub(super) fn expand_word_to_fields<'a>(
        &'a mut self,
        word: &'a Word,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>>> + Send + 'a>> {
        Box::pin(async move {
            // Taken at once, so words nested in this one never see it.
            let for_glob = std::mem::take(&mut self.fields_for_glob);
            if Self::has_indirect_part(word)
                && let Some(desugared) = Box::pin(self.desugar_indirect(word)).await?
            {
                self.fields_for_glob = for_glob;
                return self.expand_word_to_fields(&desugared).await;
            }
            // `${c[$(cmd)]:-"a b"}` alone: the checks below read the element,
            // so its key is expanded (once) before them.
            if let [part] = word.parts.as_slice()
                && let Some(part) = self.prepare_part(part, word.quoted, false, false).await?
            {
                let mut keyed = word.clone();
                keyed.parts = vec![*part];
                self.fields_for_glob = for_glob;
                return self.expand_word_to_fields(&keyed).await;
            }
            // Check if the word contains only an array expansion or $@/$*
            if word.parts.len() == 1 {
                // Handle $@ and $* as special parameters
                if let WordPart::Variable(name) = &word.parts[0] {
                    if name == "@" {
                        let positional = self
                            .call_stack
                            .last()
                            .map(|f| f.positional.clone())
                            .unwrap_or_default();
                        if word.quoted {
                            // "$@" preserves individual positional params
                            return Ok(positional);
                        }
                        return self.unquoted_positional_fields(&positional);
                    }
                    if name == "*" {
                        let positional = self
                            .call_stack
                            .last()
                            .map(|f| f.positional.clone())
                            .unwrap_or_default();
                        if word.quoted {
                            // "$*" joins with first char of IFS.
                            // IFS unset → space; IFS="" → no separator.
                            let sep = match self.scoped.variables.get("IFS") {
                                Some(ifs) => ifs
                                    .chars()
                                    .next()
                                    .map(|c| c.to_string())
                                    .unwrap_or_default(),
                                None => " ".to_string(),
                            };
                            return Ok(vec![positional.join(&sep)]);
                        }
                        return self.unquoted_positional_fields(&positional);
                    }
                }
                if let WordPart::ArrayAccess { name, index } = &word.parts[0]
                    && (index == "@" || index == "*")
                {
                    let Some(items) = self.array_view(name) else {
                        // `"${unset[*]}"` is one empty field.
                        return Ok(if word.quoted && index == "*" {
                            vec![String::new()]
                        } else {
                            Vec::new()
                        });
                    };
                    let values: Vec<String> = items.into_iter().map(|(_, v)| v).collect();
                    // "${arr[*]}" joins into single field with IFS; "${arr[@]}" keeps separate
                    if word.quoted && index == "*" {
                        let sep = self.get_ifs_separator();
                        return Ok(vec![values.join(&sep)]);
                    }
                    if !word.quoted {
                        // Unquoted, the elements split like `$@`.
                        return self.unquoted_positional_fields(&values);
                    }
                    return Ok(values);
                }
                // "${a[@]/x/y}", "${@^}", "${a[@]@Q}": one field per element.
                if let Some((elems, star)) = self.elementwise_fields(&word.parts[0]) {
                    if word.quoted {
                        if star {
                            return Ok(vec![elems.join(&self.star_separator())]);
                        }
                        return Ok(elems);
                    }
                    let mut fields = Vec::new();
                    for e in &elems {
                        fields.extend(self.ifs_split(e)?);
                    }
                    return Ok(fields);
                }
                // `${!arr[@]}` / `${!prefix@}` and their `*` forms.
                if let Some((names, star)) = self.name_list_part(&word.parts[0]) {
                    if word.quoted {
                        if star {
                            return Ok(vec![names.join(&self.star_separator())]);
                        }
                        return Ok(names);
                    }
                    if star && matches!(self.scoped.variables.get("IFS"), Some(v) if v.is_empty()) {
                        // bash: a null IFS joins the `*` form into one field,
                        // keys with a space, names with nothing.
                        let sep = if matches!(word.parts[0], WordPart::ArrayIndices { .. }) {
                            " "
                        } else {
                            ""
                        };
                        let joined = names.join(sep);
                        return Ok(if joined.is_empty() {
                            Vec::new()
                        } else {
                            vec![joined]
                        });
                    }
                    return self.unquoted_positional_fields(&names);
                }
            }

            // "x$@y", x"${a[@]}"y, "${1+"$@"}": a quoted `@` expansion yields
            // one field per element even inside a larger word; the text
            // before it joins the first element and the text after the last.
            if let Some(fields) = self.expand_at_word_fields(word).await? {
                return Ok(fields);
            }

            let has_mixed_part_quotes =
                word.part_quoted.iter().any(|q| *q) && word.part_quoted.iter().any(|q| !*q);
            if has_mixed_part_quotes {
                return self.split_word_segments(word, for_glob).await;
            }

            // For other words, expand to a single field then apply IFS word splitting
            // when the word is unquoted and contains an expansion.
            // Per POSIX, unquoted variable/command/arithmetic expansion results undergo
            // field splitting on IFS.
            // IFS splitting applies to unquoted expansions only.
            let has_expansion =
                !word.quoted && word.parts.iter().any(Self::is_field_split_expansion);

            // Only expansion results split: literal text next to them
            // (`${w}:b` with IFS=:) and quoted text inside an operand
            // (`${v:-"a b"}`) stay whole.
            if has_expansion && (word.parts.len() > 1 || self.quoted_operand_used(&word.parts[0])) {
                return self.split_word_segments(word, for_glob).await;
            }

            let expanded = self.expand_word_inner(word, None).await?;
            if has_expansion {
                self.ifs_split(&expanded)
            } else {
                Ok(vec![expanded])
            }
        })
    }

    /// `name=` / `name+=` / `name[i]=` at the start of a word: the
    /// assignment-looking argument whose value is not field-split.
    pub(crate) fn is_assignment_prefix(s: &str) -> bool {
        let Some(eq) = s.find('=') else {
            return false;
        };
        let lhs = s[..eq].strip_suffix('+').unwrap_or(&s[..eq]);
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

    /// Unquoted `$@` / `$*` alone: bash joins the parameters with the first
    /// IFS character and splits the result, so a non-whitespace IFS keeps
    /// empty parameters as empty fields; a null IFS keeps each non-empty
    /// parameter as its own field.
    fn unquoted_positional_fields(&self, positional: &[String]) -> Result<Vec<String>> {
        match self.scoped.variables.get("IFS") {
            Some(ifs) if ifs.is_empty() => Ok(positional
                .iter()
                .filter(|p| !p.is_empty())
                .cloned()
                .collect()),
            ifs => {
                let sep = ifs.and_then(|v| v.chars().next()).unwrap_or(' ');
                self.ifs_split(&positional.join(sep.encode_utf8(&mut [0; 4])))
            }
        }
    }

    /// Names listed by `${!arr[@]}` (keys) or `${!prefix@}` (variable
    /// names), with whether it is the `*` form.
    fn name_list_part(&self, part: &WordPart) -> Option<(Vec<String>, bool)> {
        match part {
            WordPart::ArrayIndices { name, star } => Some((self.array_keys(name), *star)),
            WordPart::PrefixMatch { prefix, star } => Some((self.prefix_names(prefix), *star)),
            _ => None,
        }
    }

    /// Sorted names of set variables starting with `prefix`.
    fn prefix_names(&self, prefix: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .scoped
            .variables
            .keys()
            .filter(|k| k.starts_with(prefix))
            // THREAT[TM-INF-017]: Hide internal/hidden marker variables
            .filter(|k| !Self::is_hidden_variable(k))
            .cloned()
            .collect();
        // Array names count too, even an empty `hello=()`.
        for k in self
            .scoped
            .arrays
            .keys()
            .chain(self.scoped.assoc_arrays.keys())
        {
            if k.starts_with(prefix) && !names.contains(k) && !Self::is_hidden_variable(k) {
                names.push(k.clone());
            }
        }
        for k in self.env.keys() {
            if k.starts_with(prefix)
                && !names.contains(k)
                // THREAT[TM-INF-017]: Hide internal/hidden marker variables
                && !Self::is_hidden_variable(k)
            {
                names.push(k.clone());
            }
        }
        names.shared_sort();
        names
    }

    /// `${v:-"a b"}` / `${v:+...}` whose operand holds double quotes and will
    /// be used: its quoted text must be kept out of field splitting.
    fn quoted_operand_used(&self, part: &WordPart) -> bool {
        let WordPart::ParameterExpansion {
            name,
            operator,
            operand,
            colon_variant,
        } = part
        else {
            return false;
        };
        let use_when_set = match operator {
            ParameterOp::UseDefault => false,
            ParameterOp::UseReplacement => true,
            _ => return false,
        };
        if !operand.contains(['"', '\\']) {
            return false;
        }
        let (is_set, value) = self.resolve_param_expansion_name(name);
        let unset_or_null = !is_set || (*colon_variant && value.is_empty());
        use_when_set != unset_or_null
    }

    /// Field-split a word part by part: literal and quoted parts are
    /// protected, unquoted expansion results split, and the fields they
    /// make join the text around them (`1${u:-"2 3" "4 5"}6` gives
    /// `12 3` and `4 56`).
    ///
    /// `for_glob`: the fields are globbed next, so quoted operand text is
    /// escaped (see [`Self::expand_word_to_glob_fields`]).
    async fn split_word_segments(&mut self, word: &Word, for_glob: bool) -> Result<Vec<String>> {
        let escape = for_glob
            && !word.has_unquoted_glob
            && word.parts.iter().enumerate().any(|(idx, part)| {
                !Self::part_is_quoted(word, idx) && self.quoted_operand_used(part)
            });
        let ifs_null = matches!(self.scoped.variables.get("IFS"), Some(v) if v.is_empty());
        // A null IFS never splits, but unquoted `$@`/`$*` still yield one
        // field per parameter: each starts a new group of segments.
        let mut tilde_leases = Vec::new();
        let mut groups: Vec<Vec<(String, bool, bool)>> = vec![Vec::new()];
        for (idx, part) in word.parts.iter().enumerate() {
            let quoted = word.part_quoted.get(idx).copied().unwrap_or(word.quoted);
            let elements = match part {
                WordPart::Variable(name) if !quoted && (name == "@" || name == "*") => Some((
                    self.call_stack
                        .last()
                        .map(|f| f.positional.clone())
                        .unwrap_or_default(),
                    None,
                )),
                // bash joins the `*` forms under a null IFS: keys with a
                // space, names with nothing.
                WordPart::ArrayIndices { star, .. } | WordPart::PrefixMatch { star, .. }
                    if !quoted =>
                {
                    let sep = match part {
                        WordPart::ArrayIndices { .. } => " ",
                        _ => "",
                    };
                    self.name_list_part(part)
                        .map(|(names, _)| (names, star.then_some(sep)))
                }
                _ => None,
            };
            if let Some((positional, null_ifs_join)) = elements {
                if ifs_null && let Some(sep) = null_ifs_join {
                    if let Some(group) = groups.last_mut() {
                        group.push((positional.join(sep), false, false));
                    }
                } else if ifs_null {
                    for (i, p) in positional.into_iter().enumerate() {
                        if i > 0 {
                            groups.push(Vec::new());
                        }
                        if let Some(group) = groups.last_mut() {
                            group.push((p, false, false));
                        }
                    }
                } else {
                    let sep = self
                        .scoped
                        .variables
                        .get("IFS")
                        .and_then(|v| v.chars().next())
                        .unwrap_or(' ');
                    let joined = positional.join(sep.encode_utf8(&mut [0; 4]));
                    if let Some(group) = groups.last_mut() {
                        group.push((joined, false, false));
                    }
                }
                continue;
            }
            let keyed = self.prepare_part(part, quoted, false, false).await?;
            let part = keyed.as_deref().unwrap_or(part);
            if !quoted && self.quoted_operand_used(part) {
                let WordPart::ParameterExpansion { operand, .. } = part else {
                    continue;
                };
                let inner = self.operand_word(operand, false)?;
                for (i, p) in inner.parts.iter().enumerate() {
                    let q = inner.part_quoted.get(i).copied().unwrap_or(false);
                    let segment = match p {
                        // Unquoted operand text is expansion output: it splits.
                        WordPart::Literal(s) if !q => (s.clone(), false, false),
                        _ => {
                            self.mixed_word_segment(&inner, i, p, q, &mut tilde_leases)
                                .await?
                        }
                    };
                    let segment = if escape {
                        (
                            Self::escape_glob_segment(&segment.0, q),
                            segment.1,
                            segment.2,
                        )
                    } else {
                        segment
                    };
                    if let Some(group) = groups.last_mut() {
                        group.push(segment);
                    }
                }
                continue;
            }
            let segment = self
                .mixed_word_segment(word, idx, part, quoted, &mut tilde_leases)
                .await?;
            let segment = if escape {
                (
                    Self::escape_glob_segment(&segment.0, quoted),
                    segment.1,
                    segment.2,
                )
            } else {
                segment
            };
            if let Some(group) = groups.last_mut() {
                group.push(segment);
            }
        }
        // Set last: the expansions above glob words of their own.
        self.glob_fields_escaped = escape;
        if groups.len() == 1 {
            return self.split_marked_segments(groups.pop().unwrap_or_default());
        }
        let mut out = Vec::new();
        for group in groups {
            out.extend(self.split_marked_segments(group)?);
            if out.len() > self.limits.max_word_split_fields {
                return Err(self.word_split_limit());
            }
        }
        Ok(out)
    }

    /// Text of a field where a backslash quotes the next character.
    fn escape_glob_segment(text: &str, quoted: bool) -> String {
        if quoted {
            Self::quote_expansion_for_quoted_glob(text)
        } else {
            text.replace('\\', "\\\\")
        }
    }

    /// One part of a mixed-quote word as `(value, protected, keeps_empty)`:
    /// quoted parts and literals are protected from IFS splitting; an empty
    /// quoted part still makes a field.
    async fn mixed_word_segment(
        &mut self,
        word: &Word,
        idx: usize,
        part: &WordPart,
        part_is_quoted: bool,
        tilde_leases: &mut Vec<crate::limits::ExecutionBudgetLease>,
    ) -> Result<(String, bool, bool)> {
        let part_has_expansion = Self::is_field_split_expansion(part);
        let value = if let WordPart::Literal(s) = part {
            // A leading `~` sees the whole word (`~$v` stays literal).
            let expanded = if idx == 0 && !part_is_quoted && s.contains('~') {
                self.tilde_expand_word_literal(word, 0, s)?
            } else {
                None
            };
            if let Some(expanded) = expanded {
                let (value, lease) = expanded.into_parts();
                tilde_leases.extend(lease);
                value
            } else {
                s.clone()
            }
        } else {
            let single = Word {
                parts: vec![part.clone()],
                quoted: part_is_quoted,
                has_unquoted_glob: false,
                part_quoted: vec![part_is_quoted],
                raw: None,
            };
            self.expand_word(&single).await?
        };
        if part_has_expansion && !part_is_quoted {
            return Ok((value, false, false));
        }
        let value = if part_is_quoted && part_has_expansion && word.has_unquoted_glob {
            Self::quote_expansion_for_quoted_glob(&value)
        } else {
            value
        };
        let preserves_empty_field = part_is_quoted && value.is_empty();
        Ok((value, true, preserves_empty_field))
    }

    /// Join `(value, protected, keeps_empty)` segments into one string and
    /// IFS-split it: only unprotected segments split, and protected
    /// boundaries still separate fields created by unquoted expansions.
    fn split_marked_segments(&self, segments: Vec<(String, bool, bool)>) -> Result<Vec<String>> {
        let mut sentinel_haystack = self
            .scoped
            .variables
            .get("IFS")
            .cloned()
            .unwrap_or_default();
        for (value, _, _) in &segments {
            sentinel_haystack.push_str(value);
        }
        // Pick a sentinel char absent from the data so empty quoted
        // fields survive splitting and can be stripped afterward. If no
        // candidate is free (astronomically unlikely), skip the sentinel
        // rather than fall back to NUL, which is a valid data byte.
        let empty_field_sentinel = segments
            .iter()
            .any(|(_, _, preserves_empty_field)| *preserves_empty_field)
            .then(|| {
                OPERAND_QUOTE_MARK_CANDIDATES
                    .iter()
                    .copied()
                    .find(|candidate| !sentinel_haystack.contains(*candidate))
            })
            .flatten();

        // Protected-span markers, likewise chosen absent from the
        // data so a value holding any byte (`\x01` included) stays data.
        let mut free_marks = OPERAND_QUOTE_MARK_CANDIDATES
            .iter()
            .copied()
            .filter(|c| Some(*c) != empty_field_sentinel && !sentinel_haystack.contains(*c));
        let marks = free_marks.next().zip(free_marks.next());

        let mut expanded_for_split = String::new();
        for (value, is_protected, preserves_empty_field) in segments {
            if is_protected {
                // Field splitting scans the whole expanded word. Mark literal and
                // quoted segments as protected so unquoted expansion delimiters can
                // still create boundaries between adjacent protected segments.
                if let Some((start, _)) = marks {
                    expanded_for_split.push(start);
                }
                if preserves_empty_field && let Some(empty_field_sentinel) = empty_field_sentinel {
                    expanded_for_split.push(empty_field_sentinel);
                }
                expanded_for_split.push_str(&value);
                if let Some((_, end)) = marks {
                    expanded_for_split.push(end);
                }
            } else {
                expanded_for_split.push_str(&value);
            }
        }
        let mut fields = self.ifs_split_marked(
            &expanded_for_split,
            self.limits.max_word_split_fields,
            marks,
        )?;
        if let Some(empty_field_sentinel) = empty_field_sentinel {
            for field in &mut fields {
                field.retain(|ch| ch != empty_field_sentinel);
            }
        }
        Ok(fields)
    }

    /// Fields of a word holding a quoted `@` expansion (`"x$@y"`,
    /// `"${a[@]}"z`, `"${1+"$@"}"`), or `None` when it has none and the
    /// ordinary single-field path applies.
    async fn expand_at_word_fields(&mut self, word: &Word) -> Result<Option<Vec<String>>> {
        // Per-part flags are only recorded for mixed words; otherwise the
        // whole word's quoting applies to every part.
        let mixed = word.part_quoted.iter().any(|q| *q);
        let part_quoted = |idx: usize| {
            if mixed {
                word.part_quoted.get(idx).copied().unwrap_or(false)
            } else {
                word.quoted
            }
        };
        let quoted_at = |idx: usize, part: &WordPart| {
            (part_quoted(idx) && Self::is_at_part(part)) || Self::at_operand_part(part).is_some()
        };
        if !word
            .parts
            .iter()
            .enumerate()
            .any(|(idx, part)| quoted_at(idx, part))
        {
            return Ok(None);
        }
        // Each field under construction is a list of segments.
        let mut tilde_leases = Vec::new();
        let mut fields: Vec<Vec<(String, bool, bool)>> = vec![Vec::new()];
        for (idx, part) in word.parts.iter().enumerate() {
            let q = part_quoted(idx);
            let keyed = self.prepare_part(part, q, false, false).await?;
            let part = keyed.as_deref().unwrap_or(part);
            if let Some(elems) = self.part_at_fields(part, q).await? {
                for (i, elem) in elems.into_iter().enumerate() {
                    if i > 0 {
                        fields.push(Vec::new());
                    }
                    let elem = if word.has_unquoted_glob {
                        Self::quote_expansion_for_quoted_glob(&elem)
                    } else {
                        elem
                    };
                    if let Some(field) = fields.last_mut() {
                        field.push((elem, true, true));
                    }
                }
                continue;
            }
            let segment = self
                .mixed_word_segment(word, idx, part, q, &mut tilde_leases)
                .await?;
            if let Some(field) = fields.last_mut() {
                field.push(segment);
            }
        }
        let mut out = Vec::new();
        for segments in fields {
            if segments.is_empty() {
                continue;
            }
            out.extend(self.split_marked_segments(segments)?);
            if out.len() > self.limits.max_word_split_fields {
                return Err(self.word_split_limit());
            }
        }
        Ok(Some(out))
    }

    /// `$@`, `${a[@]}`, and per-element operators on them (`${@^}`,
    /// `${a[@]/x/y}`): one field per element when quoted.
    fn is_at_part(part: &WordPart) -> bool {
        match part {
            WordPart::Variable(name) => name == "@",
            WordPart::ArrayAccess { index, .. } => index == "@",
            WordPart::ParameterExpansion { name, operator, .. } => {
                Self::is_elementwise_op(operator) && (name == "@" || name.ends_with("[@]"))
            }
            WordPart::Transformation { name, .. } => name == "@" || name.ends_with("[@]"),
            WordPart::Substring { name, .. } => name == "@" || name.ends_with("[@]"),
            WordPart::ArrayIndices { star, .. } | WordPart::PrefixMatch { star, .. } => !star,
            _ => false,
        }
    }

    /// `${x-word}` / `${x+word}` whose operand holds an `@` expansion
    /// (`${1+"$@"}`): `(name, operand, colon, use_when_set)`.
    fn at_operand_part(part: &WordPart) -> Option<(&str, &str, bool, bool)> {
        let WordPart::ParameterExpansion {
            name,
            operator,
            operand,
            colon_variant,
        } = part
        else {
            return None;
        };
        let use_when_set = match operator {
            ParameterOp::UseDefault => false,
            ParameterOp::UseReplacement => true,
            _ => return None,
        };
        // `${!r}` may name an array slice (`r='a[@]'`).
        (operand.contains("$@")
            || operand.contains("${@")
            || operand.contains("[@]}")
            || operand.contains("${!"))
        .then_some((
            name.as_str(),
            operand.as_str(),
            *colon_variant,
            use_when_set,
        ))
    }

    /// Elements of a part that expands to one field per element here, or
    /// `None` when it expands to a single string.
    async fn part_at_fields(
        &mut self,
        part: &WordPart,
        quoted: bool,
    ) -> Result<Option<Vec<String>>> {
        if let Some((name, operand, colon, use_when_set)) = Self::at_operand_part(part) {
            let (is_set, value) = self.resolve_param_expansion_name(name);
            let unset_or_null = !is_set || (colon && value.is_empty());
            if use_when_set == unset_or_null {
                return Ok(None);
            }
            let inner = self.operand_word(operand, quoted)?;
            let fields = self.expand_word_to_fields(&inner).await?;
            // bash: inside double quotes an operand whose `"$@"` is empty
            // still leaves one empty field (`"${x-"$@"}"`).
            if quoted && fields.is_empty() {
                return Ok(Some(vec![String::new()]));
            }
            return Ok(Some(fields));
        }
        if !quoted || !Self::is_at_part(part) {
            return Ok(None);
        }
        Ok(Some(match part {
            WordPart::Variable(_) => self
                .call_stack
                .last()
                .map(|f| f.positional.clone())
                .unwrap_or_default(),
            WordPart::ArrayAccess { name, .. } => self
                .array_view(name)
                .map(|items| items.into_iter().map(|(_, v)| v).collect())
                .unwrap_or_default(),
            WordPart::ArrayIndices { .. } | WordPart::PrefixMatch { .. } => self
                .name_list_part(part)
                .map(|(n, _)| n)
                .unwrap_or_default(),
            _ => match self.elementwise_fields(part) {
                Some((elems, _)) => elems,
                None => return Ok(None),
            },
        }))
    }

    /// A `${x-word}` operand as a word of its own.
    fn operand_word(&self, operand: &str, outer_quoted: bool) -> Result<Word> {
        let text = Self::default_operand(operand, !outer_quoted);
        let (parsed, mark, forced) = self.parse_marked_operand_checked(&text)?;
        Ok(Self::assemble_marked_word(
            parsed,
            mark,
            forced,
            outer_quoted,
        ))
    }

    /// An operand as it expands, for `analyze`, which must see the commands
    /// in it (TM-ESC-032). They are not those of the text as written: quotes
    /// change before it is parsed. `quoted`: the `${...}` is inside `"..."`.
    pub(crate) fn operand_as_expanded(
        operator: &ParameterOp,
        operand: &str,
        quoted: bool,
        max_depth: usize,
        max_fuel: usize,
    ) -> Result<Word> {
        match operator {
            ParameterOp::UseDefault
            | ParameterOp::AssignDefault
            | ParameterOp::Error
            | ParameterOp::UseReplacement => {
                let text = Self::default_operand(operand, !quoted);
                Self::marked_word(&text, quoted, max_depth, max_fuel)
            }
            // Patterns and replacements read as unquoted text everywhere.
            _ => {
                let text = Self::single_quotes_as_quoted(operand);
                Self::marked_word(&text, false, max_depth, max_fuel)
            }
        }
    }

    /// An operand whose quotes are ready for [`Self::marked_operand_source`]:
    /// its double-quoted spans (and all of it, inside an outer `"..."`)
    /// become quoted parts.
    fn marked_word(
        operand: &str,
        outer_quoted: bool,
        max_depth: usize,
        max_fuel: usize,
    ) -> Result<Word> {
        let (stripped, quote_mark, force_quoted) = Self::marked_operand_source(operand);
        let parsed = Parser::parse_word_string_result(&stripped, max_depth, max_fuel)?;
        Ok(Self::assemble_marked_word(
            parsed,
            quote_mark,
            force_quoted,
            outer_quoted,
        ))
    }

    fn assemble_marked_word(
        parsed: Word,
        quote_mark: Option<char>,
        force_quoted: bool,
        outer_quoted: bool,
    ) -> Word {
        let mut parts = Vec::new();
        let mut part_quoted = Vec::new();
        let mut in_marked = false;
        for part in parsed.parts {
            match part {
                WordPart::Literal(s) => {
                    let mut lit = String::new();
                    for ch in s.chars() {
                        if Some(ch) == quote_mark {
                            if !lit.is_empty() {
                                parts.push(WordPart::Literal(std::mem::take(&mut lit)));
                                part_quoted.push(outer_quoted || in_marked || force_quoted);
                            }
                            in_marked = !in_marked;
                        } else {
                            lit.push(ch);
                        }
                    }
                    if !lit.is_empty() {
                        parts.push(WordPart::Literal(lit));
                        part_quoted.push(outer_quoted || in_marked || force_quoted);
                    }
                }
                other => {
                    parts.push(other);
                    part_quoted.push(outer_quoted || in_marked || force_quoted);
                }
            }
        }
        Word {
            quoted: !part_quoted.is_empty() && part_quoted.iter().all(|q| *q),
            parts,
            has_unquoted_glob: false,
            part_quoted,
            raw: None,
        }
    }

    /// Expansion parts whose unquoted result undergoes IFS field splitting.
    pub(super) fn is_field_split_expansion(part: &WordPart) -> bool {
        matches!(
            part,
            WordPart::Variable(_)
                | WordPart::CommandSubstitution(_)
                | WordPart::ArithmeticExpansion(_)
                | WordPart::Length(_)
                | WordPart::ArrayLength(_)
                | WordPart::ParameterExpansion { .. }
                | WordPart::ArrayAccess { .. }
                | WordPart::IndirectExpansion { .. }
                | WordPart::IndirectSuffix { .. }
                | WordPart::PrefixMatch { .. }
                | WordPart::ArrayIndices { .. }
                | WordPart::Substring { .. }
                | WordPart::Transformation { .. }
        )
    }

    /// Resolve name for parameter expansion, handling array subscripts and special params.
    /// Returns (is_set, expanded_value).
    pub(super) fn resolve_param_expansion_name(&self, name: &str) -> (bool, String) {
        // Check for array subscript pattern: name[@] or name[*]
        let is_star = name.ends_with("[*]");
        if let Some(arr_name) = name
            .strip_suffix("[@]")
            .or_else(|| name.strip_suffix("[*]"))
        {
            // Resolve nameref: if arr_name is a nameref, follow it to the target
            let resolved_arr_name = self.resolve_nameref(arr_name);
            let sep = if is_star {
                self.star_separator()
            } else {
                " ".to_string()
            };
            let values = self.array_values(resolved_arr_name);
            return (!values.is_empty(), values.join(&sep));
        }

        // Check for array element subscript: name[key]
        if let Some(bracket) = name.find('[')
            && name.ends_with(']')
        {
            let arr_name = &name[..bracket];
            // Resolve nameref: if arr_name is a nameref, follow it to the target
            let resolved_arr_name = self.resolve_nameref(arr_name);
            let key = &name[bracket + 1..name.len() - 1];
            if let Some(arr) = self.scoped.assoc_arrays.get(resolved_arr_name) {
                let expanded_key = self.expand_variable_or_literal(key);
                return match arr.get(&expanded_key) {
                    Some(v) => (true, v.clone()),
                    None => (false, String::new()),
                };
            }
            if let Some(arr) = self.scoped.arrays.get(resolved_arr_name) {
                return match self
                    .read_indexed_array_subscript(resolved_arr_name, key)
                    .and_then(|idx| arr.get(&idx))
                {
                    Some(v) => (true, v.clone()),
                    None => (false, String::new()),
                };
            }
            return match self.scalar_element(resolved_arr_name, key) {
                Some(v) => (true, v),
                None => (false, String::new()),
            };
        }

        // Special parameters @ and *
        if name == "@" || name == "*" {
            if let Some(frame) = self.call_stack.last() {
                let is_set = !frame.positional.is_empty();
                let sep = if name == "*" {
                    self.star_separator()
                } else {
                    " ".to_string()
                };
                return (is_set, frame.positional.join(&sep));
            }
            return (false, String::new());
        }

        // Regular variable
        let is_set = self.is_variable_set(name);
        let value = self.expand_variable(name);
        if !is_set {
            // `${a-x}` on an array tests `a[0]`: `a=("")` is set.
            let resolved = self.resolve_nameref(name);
            let elem = match self.scoped.arrays.get(resolved) {
                Some(arr) => arr.get(&0).cloned(),
                None => self
                    .scoped
                    .assoc_arrays
                    .get(resolved)
                    .and_then(|arr| arr.get("0").cloned()),
            };
            if let Some(v) = elem {
                return (true, v);
            }
        }
        (is_set, value)
    }

    /// Return individual elements for multi-element parameter names ($@, $*, arr[@], arr[*]).
    /// Returns None for scalar variables.
    pub(super) fn resolve_param_expansion_elements(&self, name: &str) -> Option<Vec<String>> {
        if name == "@" || name == "*" {
            if let Some(frame) = self.call_stack.last() {
                return Some(frame.positional.clone());
            }
            return Some(Vec::new());
        }
        if let Some(arr_name) = name
            .strip_suffix("[@]")
            .or_else(|| name.strip_suffix("[*]"))
        {
            return Some(self.array_values(arr_name));
        }
        None
    }

    /// `s` as (char, protected) pairs: text between the `marks` pair is
    /// protected from splitting; the marks themselves are dropped.
    fn quote_marker_chars(s: &str, marks: Option<(char, char)>) -> Vec<(char, bool)> {
        let mut quoted = false;
        let mut chars = Vec::new();
        for c in s.chars() {
            match marks {
                Some((start, _)) if c == start => quoted = true,
                Some((_, end)) if c == end => quoted = false,
                _ => chars.push((c, quoted)),
            }
        }
        chars
    }

    /// Split a string on IFS characters according to POSIX rules.
    ///
    /// - IFS whitespace (space, tab, newline) collapses; leading/trailing stripped.
    /// - IFS non-whitespace chars are significant delimiters. Two adjacent produce
    ///   an empty field between them.
    /// - `<ws><nws><ws>` = single delimiter (ws absorbed into the nws delimiter).
    /// - Empty IFS → no splitting. Unset IFS → default " \t\n".
    pub(super) fn ifs_split(&self, s: &str) -> Result<Vec<String>> {
        self.ifs_split_limited(s, self.limits.max_word_split_fields)
    }

    /// Split a string on IFS characters, returning an error if resource caps are exceeded.
    pub(super) fn ifs_split_limited(&self, s: &str, limit: usize) -> Result<Vec<String>> {
        self.ifs_split_marked(s, limit, None)
    }

    /// `ifs_split_limited` where text between the `marks` pair is protected
    /// from splitting (the marks are removed).
    fn ifs_split_marked(
        &self,
        s: &str,
        limit: usize,
        marks: Option<(char, char)>,
    ) -> Result<Vec<String>> {
        // Clamp so callers passing a larger value (e.g. remaining array capacity)
        // cannot bypass the configured max_word_split_fields cap.
        let limit = limit.min(self.limits.max_word_split_fields);
        if limit == 0 {
            return Ok(Vec::new());
        }

        let ifs = self
            .scoped
            .variables
            .get("IFS")
            .cloned()
            .unwrap_or_else(|| " \t\n".to_string());

        if ifs.is_empty() {
            let field: String = Self::quote_marker_chars(s, marks)
                .into_iter()
                .map(|(c, _)| c)
                .collect();
            // An empty unquoted result makes no field (`IFS=; $empty`).
            if field.is_empty() {
                return Ok(Vec::new());
            }
            let bytes = field.len();
            return self.push_ifs_field(Vec::new(), field, limit, bytes);
        }

        let is_ifs = |c: char, quoted: bool| !quoted && ifs.contains(c);
        let is_ifs_ws = |c: char, quoted: bool| !quoted && ifs.contains(c) && " \t\n".contains(c);
        let is_ifs_nws = |c: char, quoted: bool| !quoted && ifs.contains(c) && !" \t\n".contains(c);
        let all_whitespace_ifs = ifs.chars().all(|c| " \t\n".contains(c));
        let chars = Self::quote_marker_chars(s, marks);

        if all_whitespace_ifs {
            // IFS is only whitespace: split on unquoted runs, elide empties.
            let mut fields = Vec::new();
            let mut current = String::new();
            let mut bytes = 0usize;
            for &(c, quoted) in &chars {
                if is_ifs(c, quoted) {
                    if !current.is_empty() {
                        bytes = bytes.saturating_add(current.len());
                        fields = self.push_ifs_field(
                            fields,
                            std::mem::take(&mut current),
                            limit,
                            bytes,
                        )?;
                    }
                } else {
                    current.push(c);
                }
            }
            if !current.is_empty() {
                bytes = bytes.saturating_add(current.len());
                fields = self.push_ifs_field(fields, current, limit, bytes)?;
            }
            return Ok(fields);
        }

        // Mixed or pure non-whitespace IFS.
        let mut fields: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut bytes = 0usize;
        let mut i = 0;

        // Skip leading IFS whitespace
        while i < chars.len() && is_ifs_ws(chars[i].0, chars[i].1) {
            i += 1;
        }
        // Leading non-whitespace IFS produces an empty first field
        if i < chars.len() && is_ifs_nws(chars[i].0, chars[i].1) {
            fields = self.push_ifs_field(fields, String::new(), limit, bytes)?;
            i += 1;
            while i < chars.len() && is_ifs_ws(chars[i].0, chars[i].1) {
                i += 1;
            }
        }

        while i < chars.len() {
            let (c, quoted) = chars[i];
            if is_ifs_nws(c, quoted) {
                // Non-whitespace IFS delimiter: finalize current field
                let field = std::mem::take(&mut current);
                bytes = bytes.saturating_add(field.len());
                fields = self.push_ifs_field(fields, field, limit, bytes)?;
                i += 1;
                // Consume trailing IFS whitespace
                while i < chars.len() && is_ifs_ws(chars[i].0, chars[i].1) {
                    i += 1;
                }
            } else if is_ifs_ws(c, quoted) {
                // IFS whitespace: skip it, then check for non-ws delimiter
                while i < chars.len() && is_ifs_ws(chars[i].0, chars[i].1) {
                    i += 1;
                }
                if i < chars.len() && is_ifs_nws(chars[i].0, chars[i].1) {
                    // <ws><nws> = single delimiter. Push current field.
                    let field = std::mem::take(&mut current);
                    bytes = bytes.saturating_add(field.len());
                    fields = self.push_ifs_field(fields, field, limit, bytes)?;
                    i += 1; // consume the nws char
                    while i < chars.len() && is_ifs_ws(chars[i].0, chars[i].1) {
                        i += 1;
                    }
                } else if i < chars.len() {
                    // ws alone as delimiter (no nws follows)
                    let field = std::mem::take(&mut current);
                    bytes = bytes.saturating_add(field.len());
                    fields = self.push_ifs_field(fields, field, limit, bytes)?;
                }
                // trailing ws at end → ignore (don't push empty field)
            } else {
                current.push(c);
                i += 1;
            }
        }

        if !current.is_empty() {
            bytes = bytes.saturating_add(current.len());
            fields = self.push_ifs_field(fields, current, limit, bytes)?;
        }

        Ok(fields)
    }

    pub(super) fn push_ifs_field(
        &self,
        mut fields: Vec<String>,
        field: String,
        limit: usize,
        bytes: usize,
    ) -> Result<Vec<String>> {
        if fields.len() >= limit {
            return Err(crate::limits::LimitExceeded::Memory(format!(
                "word split field limit ({limit}) exceeded"
            ))
            .into());
        }
        if bytes > self.limits.max_word_split_bytes {
            return Err(crate::limits::LimitExceeded::Memory(format!(
                "word split byte limit ({}) exceeded",
                self.limits.max_word_split_bytes
            ))
            .into());
        }
        fields.push(field);
        Ok(fields)
    }

    fn max_operand_expand_depth(&self) -> usize {
        const MAX_OPERAND_EXPAND_DEPTH: usize = 32;
        self.limits.max_ast_depth.min(MAX_OPERAND_EXPAND_DEPTH)
    }

    /// The text of a here-document.
    pub(super) async fn expand_here_doc(&mut self, body: &Word) -> Result<String> {
        self.in_here_doc = true;
        let text = self.expand_word(body).await;
        self.in_here_doc = false;
        text
    }

    /// The value of an operand. `$name` and literal text are read here; any
    /// other expansion was expanded by [`Self::prepare_operand`], and the
    /// operand then names its entry.
    pub(super) fn expand_operand(&mut self, operand: &str) -> String {
        let tilde = std::mem::take(&mut self.operand_tilde);
        // Text that no pattern match reads: quoted characters need no escape.
        let repl = std::mem::take(&mut self.operand_replacement);
        let plain = std::mem::take(&mut self.operand_text) || repl;
        if operand.is_empty() {
            return String::new();
        }
        if let Err(error) = self
            .execution_budget
            .consume_work(u64::try_from(operand.len().max(1)).unwrap_or(u64::MAX))
        {
            self.refuse(error);
            return String::new();
        }
        if operand.starts_with('\u{1}')
            && let Some(prepared) = self.prepared_operands.iter().find(|p| p.name == operand)
        {
            let (parts, mark, forced) = (
                prepared.parts.clone(),
                prepared.quote_mark,
                prepared.force_quoted,
            );
            return self.join_operand(&parts, mark, forced, tilde, repl, plain);
        }
        // Strip quotes from operand before parsing.
        // For pattern-removal operators, quoted glob chars must stay literal.
        // Track stripped double-quoted spans with a marker that cannot be
        // mistaken for a parsed top-level literal, then consume that marker
        // only from parsed literal parts. Expanded variable data is handled
        // out-of-band so attacker data cannot inject quote-state toggles.
        let (word, quote_mark, force_quoted) = match self.parse_marked_operand_checked(operand) {
            Ok(value) => value,
            Err(crate::Error::ResourceLimit(limit)) => {
                self.refuse(limit);
                return String::new();
            }
            Err(_) => return String::new(),
        };
        let parts: Vec<OperandPart> = word
            .parts
            .into_iter()
            .filter_map(|part| match part {
                WordPart::Literal(text) => Some(OperandPart::Literal(text)),
                WordPart::Variable(name) => Some(OperandPart::Value(self.expand_variable(&name))),
                // Never reached from a word: `prepare_part` ran first.
                _ => None,
            })
            .collect();
        self.join_operand(&parts, quote_mark, force_quoted, tilde, repl, plain)
    }

    /// Join an operand's literal text and values, with quoted text kept out
    /// of pattern matching.
    fn join_operand(
        &mut self,
        parts: &[OperandPart],
        quote_mark: Option<char>,
        force_quoted: bool,
        tilde: bool,
        repl: bool,
        plain: bool,
    ) -> String {
        let mut result = String::new();
        // `shopt -s patsub_replacement`, on by default as in bash 5.2.
        let matches_in_rep =
            repl && builtins::shopt_on(&self.scoped.variables, "patsub_replacement");
        let mut operand_leases = Vec::new();
        let mut in_marked = false;
        for (idx, part) in parts.iter().enumerate() {
            let s = match part {
                OperandPart::Literal(s) => s,
                OperandPart::Value(value) if repl => {
                    let quoted = in_marked || force_quoted || !matches_in_rep;
                    Self::push_replacement_text(&mut result, value, quoted);
                    continue;
                }
                OperandPart::Value(value) => {
                    Self::push_operand_expansion(
                        &mut result,
                        value,
                        !plain && (in_marked || force_quoted),
                    );
                    continue;
                }
            };
            // `${x:-~}`, `${x#~/}`: a leading unquoted `~`.
            let tilde_expanded = if tilde && idx == 0 && !force_quoted {
                let seg_end = quote_mark.and_then(|m| s.find(m)).unwrap_or(s.len());
                let continues = seg_end < s.len() || parts.len() > 1;
                let expansion = (|| {
                    let Some(mut expanded) =
                        self.tilde_expand_literal(&s[..seg_end], &[0], false, continues)?
                    else {
                        return Ok(None);
                    };
                    expanded.try_push_str(&s[seg_end..])?;
                    operand_leases.push(self.execution_budget.lease_bytes(expanded.len())?);
                    Ok::<_, crate::limits::LimitExceeded>(Some(expanded))
                })();
                match expansion {
                    Ok(expanded) => expanded,
                    Err(error) => {
                        self.refuse(error);
                        return String::new();
                    }
                }
            } else {
                None
            };
            let text = tilde_expanded.as_deref().unwrap_or(s);
            if repl && tilde_expanded.is_some() {
                // A directory is not a place for `&`.
                Self::push_replacement_text(&mut result, text, true);
            } else if repl {
                Self::push_replacement_literal(
                    &mut result,
                    text,
                    quote_mark,
                    &mut in_marked,
                    force_quoted,
                    matches_in_rep,
                );
            } else if plain {
                result.extend(text.chars().filter(|&c| Some(c) != quote_mark));
                let marks = quote_mark.map_or(0, |m| text.matches(m).count());
                in_marked ^= marks % 2 == 1;
            } else {
                Self::push_marked_literal(
                    &mut result,
                    text,
                    quote_mark,
                    &mut in_marked,
                    force_quoted,
                );
            }
        }
        result
    }

    /// Strip unescaped double-quote pairs from operand strings.
    /// In patterns like `${var#./"$other"}`, the `"` around `$other` suppress
    /// globbing but should not appear as literal characters in the pattern.
    /// Escaped quotes (`\"`) and NUL-sentinel-marked chars (`\x00"`) are kept.
    pub(super) fn strip_operand_quotes(operand: &str, quote_mark: Option<char>) -> String {
        Self::strip_operand_quotes_with_count(operand, quote_mark).0
    }

    /// Returns the stripped operand and the number of *unescaped* double quotes
    /// removed. When `quote_mark` is `Some`, each such quote is replaced by the
    /// marker (so the count equals the inserted-mark count); when `None`, the
    /// quote is dropped but still counted so callers can tell whether any real
    /// quote boundaries existed (escaped `\"` and NUL-sentinel quotes excluded).
    pub(super) fn strip_operand_quotes_with_count(
        operand: &str,
        quote_mark: Option<char>,
    ) -> (String, usize) {
        let mut result = String::with_capacity(operand.len());
        let mut unescaped_quotes = 0;
        let mut at = 0;
        while let Some(c) = operand[at..].chars().next() {
            let next = operand[at + c.len_utf8()..].chars().next();
            let kept = match (c, next) {
                // NUL sentinel: next char is literal (from lexer escape processing)
                ('\x00', Some(n)) => 1 + n.len_utf8(),
                // Escaped double quote \" → literal " (keep both for parse_word)
                ('\\', Some('"')) => 2,
                // `${...}` and `$(...)` have quotes of their own.
                ('$', Some('{' | '(')) => crate::parser::expansion_len(&operand[at..]),
                ('"', _) => {
                    // Unescaped double quote: skip it (strip the quote character).
                    unescaped_quotes += 1;
                    result.extend(quote_mark);
                    at += 1;
                    continue;
                }
                _ => c.len_utf8(),
            };
            result.push_str(&operand[at..at + kept]);
            at += kept;
        }
        (result, unescaped_quotes)
    }

    pub(super) fn operand_quote_mark(operand: &str) -> Option<char> {
        OPERAND_QUOTE_MARK_CANDIDATES
            .iter()
            .copied()
            .find(|&ch| !operand.contains(ch))
    }

    /// Parse an operand while tracking stripped quote boundaries.
    fn parse_marked_operand_checked(&self, operand: &str) -> Result<(Word, Option<char>, bool)> {
        let (stripped, mark, forced) = Self::marked_operand_source(operand);
        let word = Parser::parse_word_string_checked(
            &stripped,
            self.limits.max_ast_depth,
            self.limits.max_parser_operations,
            self.execution_budget.clone(),
        )?;
        Ok((word, mark, forced))
    }

    pub(super) fn marked_operand_source(operand: &str) -> (String, Option<char>, bool) {
        // Fast path: no double quotes means there is no quote-state to preserve,
        // so parse once and skip the bounded candidate search entirely. This
        // also avoids attacker-amplified repeated parsing of quote-free operands.
        if !operand.contains('"') {
            let stripped = Self::strip_operand_quotes(operand, None);
            return (stripped, None, false);
        }

        if let Some(quote_mark) = Self::operand_quote_mark(operand) {
            let stripped = Self::strip_operand_quotes(operand, Some(quote_mark));
            return (stripped, Some(quote_mark), false);
        }

        // Important decision: marker provenance is lost after parsing. If every
        // bounded candidate appears in the source operand, a source literal can
        // masquerade as an inserted quote-boundary marker. Fail closed instead
        // of reparsing with an unsafe marker.
        // Fail-closed: no safe marker. Only force quoted handling when real
        // unescaped quotes were stripped (not escaped `\"` or NUL-marked quotes).
        let (stripped, unescaped_quotes) = Self::strip_operand_quotes_with_count(operand, None);
        (stripped, None, unescaped_quotes > 0)
    }

    pub(super) fn push_marked_literal(
        out: &mut String,
        s: &str,
        quote_mark: Option<char>,
        in_marked: &mut bool,
        force_quoted: bool,
    ) {
        for ch in s.chars() {
            if Some(ch) == quote_mark {
                *in_marked = !*in_marked;
                continue;
            }
            Self::push_operand_char(out, ch, *in_marked || force_quoted);
        }
    }

    /// Literal text of a `${x/pat/rep}` replacement: it is not a pattern,
    /// so an unquoted `\c` is `c`. An unquoted `&` stands for the match when
    /// `matches` is set.
    fn push_replacement_literal(
        out: &mut String,
        s: &str,
        quote_mark: Option<char>,
        in_marked: &mut bool,
        force_quoted: bool,
        matches: bool,
    ) {
        let mut buf = [0u8; 4];
        let mut chars = s.chars();
        while let Some(ch) = chars.next() {
            if Some(ch) == quote_mark {
                *in_marked = !*in_marked;
                continue;
            }
            let mut quoted = *in_marked || force_quoted || !matches;
            let mut text = ch;
            if ch == '\\' && !*in_marked && !force_quoted {
                quoted = true;
                match chars.next() {
                    Some(n) if Some(n) == quote_mark => *in_marked = !*in_marked,
                    Some(n) => text = n,
                    None => {}
                }
            }
            Self::push_replacement_text(out, text.encode_utf8(&mut buf), quoted);
        }
    }

    /// Add text to a replacement as [`Self::replace_pattern`] reads it: there
    /// `&` is the match, and `\&` and `\\` are the characters. A value keeps
    /// those meanings unless it is quoted, as in bash.
    fn push_replacement_text(out: &mut String, text: &str, quoted: bool) {
        if !quoted {
            out.push_str(text);
            return;
        }
        for ch in text.chars() {
            if matches!(ch, '&' | '\\') {
                out.push('\\');
            }
            out.push(ch);
        }
    }

    /// The text of a replacement around each `&`.
    fn replacement_pieces(replacement: &str) -> Vec<String> {
        let mut pieces = vec![String::with_capacity(replacement.len())];
        let mut chars = replacement.chars().peekable();
        while let Some(ch) = chars.next() {
            let ch = match ch {
                '&' => {
                    pieces.push(String::new());
                    continue;
                }
                '\\' => chars.next_if(|c| matches!(c, '&' | '\\')).unwrap_or(ch),
                _ => ch,
            };
            if let Some(piece) = pieces.last_mut() {
                piece.push(ch);
            }
        }
        pieces
    }

    pub(super) fn push_operand_expansion(out: &mut String, s: &str, in_marked: bool) {
        for ch in s.chars() {
            Self::push_operand_char(out, ch, in_marked);
        }
    }

    pub(super) fn push_operand_char(out: &mut String, ch: char, in_marked: bool) {
        if in_marked
            && matches!(
                ch,
                '\\' | '*' | '?' | '[' | ']' | '(' | ')' | '|' | '+' | '@' | '!'
            )
        {
            out.push('\\');
        }
        out.push(ch);
    }

    pub(super) fn find_unescaped_char(pattern: &str, target: char) -> Option<usize> {
        let mut escaped = false;
        for (idx, ch) in pattern.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == target {
                return Some(idx);
            }
        }
        None
    }

    pub(super) fn has_unescaped_char(pattern: &str, target: char) -> bool {
        Self::find_unescaped_char(pattern, target).is_some()
    }

    pub(super) fn contains_unescaped_extglob(&self, pattern: &str) -> bool {
        for op in ["@(", "*(", "?(", "+(", "!("] {
            if let Some(pos) = pattern.find(op)
                && !pattern[..pos].ends_with('\\')
            {
                return true;
            }
        }
        false
    }

    pub(super) fn unescape_pattern_literal(pattern: &str) -> String {
        let mut out = String::with_capacity(pattern.len());
        let mut escaped = false;
        for ch in pattern.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        if escaped {
            out.push('\\');
        }
        out
    }

    /// Apply a parameter operator, handling per-element expansion for $@/$*/arr[@].
    ///
    /// Extracted from the async `expand_word_inner` path to keep `Vec<String>`
    /// locals off the async state machine (prevents stack overflow at depth 32).
    /// Per-element results of a pattern, case or transform operator applied
    /// to `@`, `*`, `a[@]` or `a[*]`, plus whether the subscript was `*`.
    /// Sync so the async field expansion keeps its small state machine.
    fn elementwise_fields(&mut self, part: &WordPart) -> Option<(Vec<String>, bool)> {
        let (name, results) = match part {
            // `"${a[@]+x}"` on an unset array: no field, like `"$@"`.
            WordPart::ParameterExpansion {
                name,
                operator: ParameterOp::UseReplacement,
                colon_variant,
                ..
            } if name == "@" || name.ends_with("[@]") => {
                let (is_set, value) = self.resolve_param_expansion_name(name);
                if is_set && !(*colon_variant && value.is_empty()) {
                    return None;
                }
                (name, Vec::new())
            }
            // `"${a[@]-x}"`, `"${@:=x}"` whose test passes: the elements.
            WordPart::ParameterExpansion {
                name,
                operator: ParameterOp::UseDefault | ParameterOp::AssignDefault | ParameterOp::Error,
                colon_variant,
                ..
            } if Self::is_multi_substring(name) => {
                let (is_set, value) = self.resolve_param_expansion_name(name);
                if !is_set || (*colon_variant && value.is_empty()) {
                    return None;
                }
                let elems = self.resolve_param_expansion_elements(name)?;
                (name, elems)
            }
            WordPart::ParameterExpansion {
                name,
                operator,
                operand,
                colon_variant,
            } if Self::is_elementwise_op(operator) => {
                let elems = self.resolve_param_expansion_elements(name)?;
                let (is_set, _) = self.resolve_param_expansion_name(name);
                let mut out = Vec::with_capacity(elems.len());
                let mut total = 0usize;
                for elem in &elems {
                    let r = self.apply_parameter_op(
                        elem,
                        name,
                        operator,
                        operand,
                        *colon_variant,
                        is_set,
                    );
                    // THREAT[TM-DOS]: same cap as the joined per-element path.
                    total = total.saturating_add(r.len() + 1);
                    if total > Self::MAX_EXPANSION_RESULT_BYTES {
                        self.refuse_expansion_size();
                        return None;
                    }
                    out.push(r);
                }
                (name, out)
            }
            // Quoted @ gives three arguments. Keep spaces inside the assignment.
            WordPart::Transformation {
                name,
                operator: 'A',
            } if name.ends_with("[@]") => {
                let line = self.assignment_statement(name);
                if !line.starts_with("declare ") {
                    return None;
                }
                (name, line.splitn(3, ' ').map(str::to_owned).collect())
            }
            // `"${@@A}"`: `set`, `--` and the quoted parameters.
            WordPart::Transformation {
                name,
                operator: 'A',
            } if name == "@" => {
                let words = self.resolve_param_expansion_elements(name)?;
                let quoted = self.quoted_elements(&words);
                let mut out = Vec::new();
                if !quoted.is_empty() {
                    out.extend(["set".to_owned(), "--".to_owned()]);
                    out.extend(words.iter().map(|w| Self::transform_value(w, 'Q')));
                }
                (name, out)
            }
            WordPart::Transformation {
                name,
                operator: operator @ ('K' | 'k'),
            } if name.contains('[') => (name, self.array_pairs(name, *operator == 'K')?),
            // `"${a[@]@a}"`: the attribute letters once per element.
            WordPart::Transformation {
                name,
                operator: 'a',
            } if Self::is_multi_substring(name) => {
                let joined = self.apply_transformation(name, 'a');
                let out = if joined.is_empty()
                    && self
                        .resolve_param_expansion_elements(name)
                        .is_none_or(|e| e.is_empty())
                {
                    Vec::new()
                } else {
                    joined.split(' ').map(str::to_string).collect()
                };
                (name, out)
            }
            WordPart::Transformation { name, operator }
                if matches!(operator, 'Q' | 'K' | 'k' | 'E' | 'P' | 'u' | 'U' | 'L') =>
            {
                let elems = self.resolve_param_expansion_elements(name)?;
                let mut out = Vec::with_capacity(elems.len());
                let mut total = 0usize;
                for elem in &elems {
                    let r = Self::transform_value(elem, *operator);
                    total = total.saturating_add(r.len() + 1);
                    if total > Self::MAX_EXPANSION_RESULT_BYTES {
                        self.refuse_expansion_size();
                        return None;
                    }
                    out.push(r);
                }
                (name, out)
            }
            WordPart::Substring {
                name,
                offset,
                length,
            } if Self::is_multi_substring(name) => {
                // A range error is raised by the plain expansion path.
                let items = self.slice_items(name, offset, length.as_deref()).ok()?;
                (name, items)
            }
            _ => return None,
        };
        Some((results, name == "*" || name.ends_with("[*]")))
    }

    /// `${@:offset:length}`: positional parameters counted from `$0`
    /// (offset 0 includes it); a negative offset counts back from the last.
    fn positional_slice(
        &mut self,
        offset: &str,
        length: Option<&str>,
    ) -> std::result::Result<Vec<String>, String> {
        let positional = self
            .call_stack
            .last()
            .map(|f| f.positional.clone())
            .unwrap_or_default();
        let mut all = Vec::with_capacity(positional.len() + 1);
        all.push(self.expand_variable("0"));
        all.extend(positional);
        let (start, end) = self.slice_range(all.len(), offset, length, false)?;
        all.truncate(end);
        Ok(all.split_off(start))
    }

    fn has_indirect_part(word: &Word) -> bool {
        word.parts.iter().any(|p| {
            matches!(
                p,
                WordPart::IndirectSuffix { .. } | WordPart::IndirectExpansion { .. }
            )
        })
    }

    /// The parameter `${!name...}` refers to: the value of `name` (an
    /// element when it carries a subscript). bash rejects an unset `name`
    /// ("invalid indirect expansion") and a value that is not a parameter
    /// name ("invalid variable name"); both abandon the line.
    ///
    /// Its subscript is data: see [`Self::expand_indirect_key`].
    fn indirect_target(&mut self, name: &str) -> Result<Option<String>> {
        let is_array = !name.contains('[') && self.array_view(name).is_some() && {
            let resolved = self.resolve_nameref(name);
            self.scoped.arrays.contains_key(resolved)
                || self.scoped.assoc_arrays.contains_key(resolved)
        };
        let (is_set, value) = if name.contains('[') {
            self.resolve_param_expansion_name(name)
        } else if is_array {
            // `${!a}` on an array reads element 0.
            self.resolve_param_expansion_name(&format!("{name}[0]"))
        } else {
            (self.is_variable_set(name), self.expand_variable(name))
        };
        if is_array && value.is_empty() {
            // An array with no element 0 expands to nothing.
            return Ok(None);
        }
        if !is_set {
            return Err(crate::error::Error::LineAbort(
                self.diag(format!("{name}: invalid indirect expansion\n")),
            ));
        }
        let ident = |t: &str| {
            let mut c = t.chars();
            c.next()
                .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
                && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        };
        // TM-RES-INDIRECT: a bracket indirect target is only valid when
        // the first complete `[...]` reference consumes the entire value.
        // Modern bash (5.x) rejects trailing operator/nesting text with
        // `invalid variable name` (older 3.2 ignored it); rejection also
        // keeps a nested `${!...}` from ever reaching the desugar re-parse
        // below, which re-entered indirect expansion without bound
        // (`r='a[0]:-${!r}]'` overflowed the stack). The boundary tracks
        // nested brackets and quoted text, so valid nested subscripts
        // (`a[b[0]]`) resolve whole, while `a[0]:-x]`, `a[0][1]`, and
        // unbalanced shapes are refused. Plain names, `a[$i]`, and `a[@]`
        // have no trailing text and pass through unchanged.
        let valid_boundary = match value.find('[') {
            Some(open) => crate::parser::parameter_subscript_end(&value, open)
                .is_some_and(|end| end == value.len()),
            None => true,
        };
        let valid = valid_boundary
            && (ident(&value)
                || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                || matches!(value.as_str(), "@" | "*" | "#" | "?" | "$" | "!" | "-")
                || value.find('[').is_some_and(|open| {
                    ident(&value[..open]) && value.ends_with(']') && value.len() > open + 2
                }));
        if !valid {
            return Err(self.invalid_indirect_target(&value));
        }
        Ok(Some(value))
    }

    fn invalid_indirect_target(&self, value: &str) -> crate::error::Error {
        // THREAT[TM-DOS-130]: echo a bounded prefix of the bad target.
        let shown: String = value.chars().take(256).collect();
        crate::error::Error::LineAbort(self.diag(format!("{shown}: invalid variable name\n")))
    }

    /// Expand the subscript of `part`, which came from the value `target`.
    /// L-ARITH-001: it is data, so a command or an assignment in it
    /// (`a[$(cmd)]`, `a[${PS4:=$x}]`) is refused.
    async fn expand_indirect_key(&mut self, part: &mut WordPart, target: &str) -> Result<()> {
        let Some((array, key)) = Self::part_element(part) else {
            return Ok(());
        };
        // Without one of these no spelling runs or assigns anything (`${ cmd; }`
        // is bash's). Such a key is read in its turn: in `$((i++))${!t}` it sees
        // the new `i`.
        let blank = |rest: &str| rest.starts_with([' ', '\t', '\n', '|']);
        if !key.contains(['(', '`', '=', '@', '\\']) && !key.split("${").skip(1).any(blank) {
            return Ok(());
        }
        let element = WordPart::ArrayAccess {
            name: array.to_string(),
            index: key.to_string(),
        };
        // Inside of an argument that is data itself, its guard is active.
        let outermost = self.argument_text.is_none();
        if outermost {
            self.argument_text = Some(self.argument_text(target));
        }
        let expanded = self.prepare_part(&element, false, false, false).await;
        if outermost && self.end_argument_text() {
            return Err(self.invalid_indirect_target(target));
        }
        if let Some(WordPart::ArrayAccess { name, index }) = expanded?.as_deref() {
            Self::set_part_key(part, name, index);
        }
        Ok(())
    }

    /// Rewrite the `${!...}` parts of `word` whose target is not a plain
    /// name (`ref='a[@]'`, `${!r:1}`, `${!a[1]}`) into the expansion the
    /// target spells, `${<target><suffix>}`, parsed under the interpreter's
    /// parser limits. `None` when nothing needs rewriting. Callers box it to
    /// keep the expansion frames small.
    async fn desugar_indirect(&mut self, word: &Word) -> Result<Option<Word>> {
        let mut out: Option<Word> = None;
        for (idx, part) in word.parts.iter().enumerate() {
            let (name, suffix) = match part {
                WordPart::IndirectSuffix { name, suffix } => (name.as_str(), suffix.clone()),
                WordPart::IndirectExpansion {
                    name,
                    operator,
                    operand,
                    colon_variant,
                } if !self.scoped.namerefs.contains_key(name) => {
                    let op = match operator {
                        None => String::new(),
                        Some(ParameterOp::UseDefault) => "-".to_string(),
                        Some(ParameterOp::AssignDefault) => "=".to_string(),
                        Some(ParameterOp::UseReplacement) => "+".to_string(),
                        Some(ParameterOp::Error) => "?".to_string(),
                        Some(_) => continue,
                    };
                    let colon = if *colon_variant && operator.is_some() {
                        ":"
                    } else {
                        ""
                    };
                    (name.as_str(), format!("{colon}{op}{operand}"))
                }
                _ => continue,
            };
            let Some(target) = self.indirect_target(name)? else {
                // An expansion of nothing: no field unquoted, `''` quoted.
                out.get_or_insert_with(|| word.clone()).parts[idx] =
                    WordPart::Variable(String::new());
                continue;
            };
            // bash tests `${!ref:-x}` with `ref='a[@]'` for set-ness only:
            // `a=("")` keeps its empty element.
            let suffix = if (target.ends_with("[@]") || target.ends_with("[*]"))
                && matches!(
                    part,
                    WordPart::IndirectExpansion {
                        colon_variant: true,
                        ..
                    }
                ) {
                suffix.strip_prefix(':').unwrap_or(&suffix).to_string()
            } else {
                suffix
            };
            let text = format!("${{{target}{suffix}}}");
            let parsed = Parser::parse_indirect_word(
                &text,
                self.limits.max_ast_depth,
                self.limits.max_parser_operations,
                self.counters.subst_depth,
                self.execution_budget.clone(),
            )?;
            let [mut new_part] = <[WordPart; 1]>::try_from(parsed.parts)
                .map_err(|_| self.report_error(&format!("{text}: bad substitution")))?;
            if matches!(
                new_part,
                WordPart::IndirectSuffix { .. } | WordPart::IndirectExpansion { .. }
            ) {
                // `${!...}` again would recurse: bash allows one level.
                return Err(self.report_error(&format!("{text}: bad substitution")));
            }
            self.expand_indirect_key(&mut new_part, &target).await?;
            out.get_or_insert_with(|| word.clone()).parts[idx] = new_part;
        }
        Ok(out)
    }

    /// `${v:o:l}` on `@`, `*`, `a[@]` or `a[*]`: a slice of elements.
    fn is_multi_substring(name: &str) -> bool {
        matches!(name, "@" | "*") || name.ends_with("[@]") || name.ends_with("[*]")
    }

    /// `${v:offset:length}` as one string: elements of a slice joined
    /// (`*` forms with the first IFS character), else a substring of the
    /// value (`${a[1]:1}` takes it from the element).
    #[inline(never)]
    fn substring_part(
        &mut self,
        name: &str,
        offset: &str,
        length: Option<&str>,
    ) -> std::result::Result<String, String> {
        if Self::is_multi_substring(name) {
            let items = self.slice_items(name, offset, length)?;
            let sep = if name.ends_with('*') {
                self.star_separator()
            } else {
                " ".to_string()
            };
            return Ok(items.join(&sep));
        }
        let value = if name.contains('[') {
            self.resolve_param_expansion_name(name).1
        } else {
            self.expand_variable(name)
        };
        let (start, end) = self.slice_range(value.chars().count(), offset, length, true)?;
        Ok(value.chars().skip(start).take(end - start).collect())
    }

    /// Elements selected by `${@:o:l}` or `${a[@]:o:l}`. An indexed array
    /// is sliced by index, not position (bash): `${a[@]:15:2}` on keys 33,
    /// 66, 99 is the first two; a negative offset counts back from the
    /// highest index plus one.
    fn slice_items(
        &mut self,
        name: &str,
        offset: &str,
        length: Option<&str>,
    ) -> std::result::Result<Vec<String>, String> {
        if matches!(name, "@" | "*") {
            return self.positional_slice(offset, length);
        }
        let base = &name[..name.len() - 3];
        let resolved = self.resolve_nameref(base).to_string();
        let Some(arr) = self.scoped.arrays.get(&resolved) else {
            let values = self.array_values(&resolved);
            let (start, end) = self.slice_range(values.len(), offset, length, false)?;
            return Ok(values[start..end].to_vec());
        };
        let mut items: Vec<(usize, String)> = arr.iter().map(|(k, v)| (*k, v.clone())).collect();
        items.sort_unstable_by_key(|(k, _)| *k);
        let off = i128::from(self.evaluate_arithmetic(offset));
        let take = match length {
            Some(expr) => {
                let n = self.evaluate_arithmetic(expr);
                if n < 0 {
                    return Err(self.arith_diag(
                        "",
                        &format!(
                            "{}: substring expression < 0",
                            arithmetic::diag_echo(expr.trim())
                        ),
                    ));
                }
                usize::try_from(n).unwrap_or(usize::MAX)
            }
            None => usize::MAX,
        };
        let start = if off < 0 {
            let top = items.last().map_or(0, |(k, _)| *k as i128 + 1);
            top + off
        } else {
            off
        };
        if start < 0 {
            return Ok(Vec::new());
        }
        Ok(items
            .into_iter()
            .filter(|(k, _)| *k as i128 >= start)
            .take(take)
            .map(|(_, v)| v)
            .collect())
    }

    /// `[start, end)` of `${v:offset:length}` over `count` items. A negative
    /// offset counts back from the end; one reaching before the start, or an
    /// offset past the end, selects nothing. A negative length counts back
    /// from the end for strings (`neg_len_from_end`); for arrays and `$@`, or
    /// when it ends before `start`, it is bash's `substring expression < 0`.
    fn slice_range(
        &mut self,
        count: usize,
        offset: &str,
        length: Option<&str>,
        neg_len_from_end: bool,
    ) -> std::result::Result<(usize, usize), String> {
        let off = self.evaluate_arithmetic(offset);
        let start = if off < 0 {
            let back = usize::try_from(off.unsigned_abs()).unwrap_or(usize::MAX);
            count.checked_sub(back)
        } else {
            usize::try_from(off).ok().filter(|&o| o <= count)
        };
        let len = length.map(|l| (l, self.evaluate_arithmetic(l)));
        if let Some((expr, n)) = len
            && n < 0
        {
            let end = usize::try_from(n.unsigned_abs())
                .ok()
                .and_then(|back| count.checked_sub(back));
            match (neg_len_from_end, start, end) {
                (true, Some(s), Some(e)) if e >= s => return Ok((s, e)),
                (true, None, _) => return Ok((0, 0)),
                _ => {
                    return Err(self.arith_diag(
                        "",
                        &format!(
                            "{}: substring expression < 0",
                            arithmetic::diag_echo(expr.trim())
                        ),
                    ));
                }
            }
        }
        let Some(start) = start else {
            return Ok((0, 0));
        };
        let end = match len {
            Some((_, n)) => start
                .saturating_add(usize::try_from(n).unwrap_or(usize::MAX))
                .min(count),
            None => count,
        };
        Ok((start, end))
    }

    fn is_elementwise_op(operator: &ParameterOp) -> bool {
        matches!(
            operator,
            ParameterOp::RemovePrefixShort
                | ParameterOp::RemovePrefixLong
                | ParameterOp::RemoveSuffixShort
                | ParameterOp::RemoveSuffixLong
                | ParameterOp::ReplaceFirst { .. }
                | ParameterOp::ReplaceAll { .. }
                | ParameterOp::UpperFirst
                | ParameterOp::UpperAll
                | ParameterOp::LowerFirst
                | ParameterOp::LowerAll
                | ParameterOp::ToggleFirst
                | ParameterOp::ToggleAll
        )
    }

    pub(super) fn apply_param_op_maybe_per_element(
        &mut self,
        value: &str,
        name: &str,
        operator: &ParameterOp,
        operand: &str,
        colon_variant: bool,
        is_set: bool,
    ) -> String {
        let needs_per_element = Self::is_elementwise_op(operator);
        if needs_per_element && let Some(elems) = self.resolve_param_expansion_elements(name) {
            let mut result = String::new();
            // An element that expands to "" still takes its place: `a=(x y)`
            // gives " y" for `${a[@]#x}` (separator by position, not by
            // whether anything came before).
            for (i, elem) in elems.iter().enumerate() {
                let expanded =
                    self.apply_parameter_op(elem, name, operator, operand, colon_variant, is_set);
                let next_len = result
                    .len()
                    .checked_add(usize::from(i > 0))
                    .and_then(|len| len.checked_add(expanded.len()));
                if next_len.is_none_or(|len| len > Self::MAX_EXPANSION_RESULT_BYTES) {
                    self.refuse_expansion_size();
                    return value.to_string();
                }
                if i > 0 {
                    result.push(' ');
                }
                result.push_str(&expanded);
            }
            return result;
        }
        self.apply_parameter_op(value, name, operator, operand, colon_variant, is_set)
    }

    /// Apply parameter expansion operator.
    /// `colon_variant`: true = check unset-or-empty, false = check unset-only.
    /// `is_set`: whether the variable is defined (distinct from being empty).
    pub(super) fn apply_parameter_op(
        &mut self,
        value: &str,
        name: &str,
        operator: &ParameterOp,
        operand: &str,
        colon_variant: bool,
        is_set: bool,
    ) -> String {
        // colon (:-) => trigger when unset OR empty
        // no-colon (-) => trigger only when unset
        let use_default = if colon_variant {
            !is_set || value.is_empty()
        } else {
            !is_set
        };
        let use_replacement = if colon_variant {
            is_set && !value.is_empty()
        } else {
            is_set
        };

        match operator {
            ParameterOp::UseDefault => {
                if use_default {
                    self.expand_default_operand(operand)
                } else {
                    value.to_string()
                }
            }
            ParameterOp::AssignDefault => {
                if use_default {
                    if self.refuse_in_argument_text().is_err() {
                        return String::new();
                    }
                    let expanded = self.expand_default_operand(operand);
                    // THREAT[TM-INJ-019]: `${readonly:=x}` ends the line.
                    if let Some(name) = self.readonly_target(name) {
                        self.record_arith_error(self.refuse_readonly(&name));
                        return String::new();
                    }
                    self.set_parameter_expansion_target(name, expanded.clone());
                    expanded
                } else {
                    value.to_string()
                }
            }
            ParameterOp::UseReplacement => {
                if use_replacement {
                    self.expand_default_operand(operand)
                } else {
                    String::new()
                }
            }
            ParameterOp::Error => {
                if use_default {
                    let expanded = self.expand_default_operand(operand);
                    let name = self.source_element_name(name);
                    let msg = if expanded.is_empty() {
                        self.diag(format!("{}: parameter null or not set\n", name))
                    } else {
                        self.diag(format!("{}: {}\n", name, expanded))
                    };
                    self.nounset_error = Some(msg);
                    String::new()
                } else {
                    value.to_string()
                }
            }
            ParameterOp::RemovePrefixShort => {
                // ${var#pattern} - remove shortest prefix match
                let expanded = self.expand_pattern_operand(operand);
                self.remove_pattern(value, &expanded, true, false)
            }
            ParameterOp::RemovePrefixLong => {
                // ${var##pattern} - remove longest prefix match
                let expanded = self.expand_pattern_operand(operand);
                self.remove_pattern(value, &expanded, true, true)
            }
            ParameterOp::RemoveSuffixShort => {
                // ${var%pattern} - remove shortest suffix match
                let expanded = self.expand_pattern_operand(operand);
                self.remove_pattern(value, &expanded, false, false)
            }
            ParameterOp::RemoveSuffixLong => {
                // ${var%%pattern} - remove longest suffix match
                let expanded = self.expand_pattern_operand(operand);
                self.remove_pattern(value, &expanded, false, true)
            }
            ParameterOp::ReplaceFirst {
                pattern,
                replacement,
            } => {
                // ${var/pattern/replacement} - replace first occurrence
                let expanded_rep = self.expand_replacement_operand(replacement);
                let expanded_pat = self.expand_replace_pattern(pattern);
                self.replace_pattern(value, &expanded_pat, &expanded_rep, false)
            }
            ParameterOp::ReplaceAll {
                pattern,
                replacement,
            } => {
                // ${var//pattern/replacement} - replace all occurrences
                let expanded_rep = self.expand_replacement_operand(replacement);
                let expanded_pat = self.expand_replace_pattern(pattern);
                self.replace_pattern(value, &expanded_pat, &expanded_rep, true)
            }
            ParameterOp::UpperFirst => self.change_case(value, operand, CaseChange::Upper, false),
            ParameterOp::UpperAll => self.change_case(value, operand, CaseChange::Upper, true),
            ParameterOp::LowerFirst => self.change_case(value, operand, CaseChange::Lower, false),
            ParameterOp::LowerAll => self.change_case(value, operand, CaseChange::Lower, true),
            ParameterOp::ToggleFirst => self.change_case(value, operand, CaseChange::Toggle, false),
            ParameterOp::ToggleAll => self.change_case(value, operand, CaseChange::Toggle, true),
        }
    }

    /// `${v^pat}`, `${v^^pat}`, `${v,pat}`, `${v,,pat}`: change the case of
    /// the first (or every) character that matches `pat` on its own. An empty
    /// pattern matches any character, as in bash.
    fn change_case(&mut self, value: &str, operand: &str, mode: CaseChange, all: bool) -> String {
        let pattern = if operand.is_empty() {
            String::new()
        } else {
            self.expand_pattern_operand(operand)
        };
        let mut out = String::with_capacity(value.len());
        let mut buf = [0u8; 4];
        for (i, ch) in value.chars().enumerate() {
            let selected = (all || i == 0)
                && (pattern.is_empty() || self.pattern_matches(ch.encode_utf8(&mut buf), &pattern));
            if !selected {
                out.push(ch);
                continue;
            }
            let upper = match mode {
                CaseChange::Upper => true,
                CaseChange::Lower => false,
                CaseChange::Toggle => !ch.is_uppercase(),
            };
            if upper {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
        }
        out
    }

    /// Replace pattern in value
    /// THREAT[TM-DOS]: Maximum expansion result size (10MB) to prevent memory
    /// amplification in global pattern replacement.
    pub(crate) const MAX_EXPANSION_RESULT_BYTES: usize = 10 * 1024 * 1024;

    fn refuse_expansion_size(&self) {
        self.refuse_expansion("expansion result byte", Self::MAX_EXPANSION_RESULT_BYTES);
    }

    fn word_split_limit(&self) -> crate::error::Error {
        crate::limits::LimitExceeded::Memory(format!(
            "word split field limit ({}) exceeded",
            self.limits.max_word_split_fields
        ))
        .into()
    }

    /// Expand the operand of `-`, `=`, `?` or `+`.
    fn expand_default_operand(&mut self, operand: &str) -> String {
        let unquoted = self.operand_outer_unquoted;
        self.operand_tilde = unquoted;
        self.operand_text = !std::mem::take(&mut self.operand_in_pattern);
        self.expand_operand(&Self::default_operand(operand, unquoted))
    }

    /// The operand of `-`, `=`, `?` or `+`. Outside double quotes a
    /// backslash quotes the next character (`${v:-a\ b}` is one word); it
    /// becomes a `"..."` span like the other quotes. Inside them it does so
    /// in the operand's own quotes (`"${v:-"a\ b"}"`), as in bash.
    fn default_operand(operand: &str, unquoted: bool) -> std::borrow::Cow<'_, str> {
        if !operand.contains('\\') && !(unquoted && operand.contains('\'')) {
            return std::borrow::Cow::Borrowed(operand);
        }
        let operand = &*if unquoted {
            Self::single_quotes_as_quoted(operand)
        } else {
            std::borrow::Cow::Borrowed(operand)
        };
        let mut out = String::with_capacity(operand.len() + 8);
        let mut in_dq = false;
        let mut at = 0;
        while let Some(c) = operand[at..].chars().next() {
            let next = operand[at + c.len_utf8()..].chars().next();
            let mut kept = c.len_utf8();
            match (c, next) {
                ('$', Some('{' | '(')) => kept = crate::parser::expansion_len(&operand[at..]),
                ('\x00', Some(n)) => kept += n.len_utf8(),
                ('\\', Some(mut n)) => {
                    kept += n.len_utf8();
                    if n == '\x00'
                        && let Some(marked) = operand[at + kept..].chars().next()
                    {
                        // A quote-marker byte keeps its sentinel.
                        n = marked;
                        kept += n.len_utf8();
                    }
                    if in_dq != unquoted {
                        out.push_str(if unquoted { "\"\x00" } else { "\x00" });
                        out.push(n);
                        out.extend(unquoted.then_some('"'));
                        at += kept;
                        continue;
                    }
                }
                ('"', _) => in_dq = !in_dq,
                _ => {}
            }
            out.push_str(&operand[at..at + kept]);
            at += kept;
        }
        std::borrow::Cow::Owned(out)
    }

    /// Expand a `#`/`%` pattern operand. Bash removes quotes there even in a
    /// double-quoted word, so `'...'` spans count as quoted (literal) text.
    pub(super) fn expand_pattern_operand(&mut self, operand: &str) -> String {
        // A pattern tilde-expands even inside double quotes (`"${x#~}"`).
        self.operand_tilde = true;
        self.expand_operand(&Self::single_quotes_as_quoted(operand))
    }

    /// Expand the replacement of `${x/pattern/rep}`. Like the pattern,
    /// bash quote-removes `'...'` there even inside double quotes
    /// (`"${y/b/'}'}"` is `a}`).
    pub(super) fn expand_replacement_operand(&mut self, operand: &str) -> String {
        self.operand_tilde = true;
        self.operand_replacement = true;
        self.expand_operand(&Self::single_quotes_as_quoted(operand))
    }

    /// Expand the pattern of `${x/pattern/rep}`. A leading `#`/`%` in the
    /// source is the anchor; a `#`/`%` that comes from expansion is literal.
    pub(super) fn expand_replace_pattern(&mut self, pattern: &str) -> String {
        let (anchor, raw) = match pattern.chars().next() {
            Some(c @ ('#' | '%')) => (Some(c), &pattern[1..]),
            _ => (None, pattern),
        };
        // After a `#`/`%` anchor the `~` is not at the pattern's start.
        let expanded = if anchor.is_some() {
            self.expand_operand(&Self::single_quotes_as_quoted(raw))
        } else {
            self.expand_pattern_operand(raw)
        };
        match anchor {
            Some(c) => format!("{c}{expanded}"),
            None if expanded.starts_with(['#', '%']) => format!("\\{expanded}"),
            None => expanded,
        }
    }

    /// Rewrite `'...'` spans outside `"..."` as `"..."` spans with every char
    /// NUL-escaped, so operand expansion treats them as quoted literals.
    pub(super) fn single_quotes_as_quoted(operand: &str) -> std::borrow::Cow<'_, str> {
        if !operand.contains('\'') {
            return std::borrow::Cow::Borrowed(operand);
        }
        let mut out = String::with_capacity(operand.len() + 8);
        let mut chars = operand.chars();
        let mut in_dq = false;
        while let Some(c) = chars.next() {
            match c {
                // `${...}` and `$(...)` have quotes of their own.
                '$' if chars.as_str().starts_with(['{', '(']) => {
                    let rest = &operand[operand.len() - chars.as_str().len() - 1..];
                    let (nested, rest) = rest.split_at(crate::parser::expansion_len(rest));
                    out.push_str(nested);
                    chars = rest.chars();
                }
                '\x00' | '\\' => {
                    out.push(c);
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                }
                '"' => {
                    in_dq = !in_dq;
                    out.push(c);
                }
                '\'' if !in_dq && out.ends_with('$') => {
                    // `$'...'` is ANSI-C quoting; operand parsing decodes it.
                    out.push(c);
                    while let Some(q) = chars.next() {
                        out.push(q);
                        if q == '\\' {
                            if let Some(n) = chars.next() {
                                out.push(n);
                            }
                        } else if q == '\'' {
                            break;
                        }
                    }
                }
                '\'' if !in_dq => {
                    out.push('"');
                    while let Some(q) = chars.next() {
                        match q {
                            '\'' => break,
                            '\x00' => {
                                out.push(q);
                                if let Some(n) = chars.next() {
                                    out.push(n);
                                }
                            }
                            _ => {
                                out.push('\x00');
                                out.push(q);
                            }
                        }
                    }
                    out.push('"');
                }
                _ => out.push(c),
            }
        }
        std::borrow::Cow::Owned(out)
    }

    /// `${var/pattern/rep}` on an expanded pattern: a leading `#` or `%`
    /// anchors at the start or end, `\\c` is a literal `c`, `*`, `?` and `[...]`
    /// are globs. Matches are leftmost-longest, as in bash. The replacement is
    /// written as [`Self::push_replacement_text`] does.
    pub(super) fn replace_pattern(
        &self,
        value: &str,
        pattern: &str,
        replacement: &str,
        global: bool,
    ) -> String {
        if pattern.is_empty() {
            return value.to_string();
        }
        let (anchor, pat) = if let Some(rest) = pattern.strip_prefix('#') {
            (PatternAnchor::Start, rest)
        } else if let Some(rest) = pattern.strip_prefix('%') {
            (PatternAnchor::End, rest)
        } else {
            (PatternAnchor::None, pattern)
        };

        let pieces = Self::replacement_pieces(replacement);
        let concat_or_original = |parts: &[&str]| {
            let mut total_len = 0usize;
            for part in parts {
                total_len = total_len.checked_add(part.len())?;
                if total_len > Self::MAX_EXPANSION_RESULT_BYTES {
                    return None;
                }
            }
            let mut result = String::with_capacity(total_len);
            for part in parts {
                result.push_str(part);
            }
            Some(result)
        };

        if pat.is_empty() {
            // ${var/#/rep} prepends, ${var/%/rep} appends.
            let replacement = &*pieces.concat();
            let joined = match anchor {
                PatternAnchor::Start => concat_or_original(&[replacement, value]),
                PatternAnchor::End => concat_or_original(&[value, replacement]),
                PatternAnchor::None => None,
            };
            return joined.unwrap_or_else(|| {
                if anchor != PatternAnchor::None {
                    self.refuse_expansion_size();
                }
                value.to_string()
            });
        }

        let Some(ranges) = self.find_pattern_matches(value, pat, anchor, global) else {
            self.refuse_pattern();
            return value.to_string();
        };
        let mut out = String::new();
        let mut last = 0;
        for (start, end) in ranges {
            out.push_str(&value[last..start]);
            for (i, piece) in pieces.iter().enumerate() {
                if i > 0 {
                    out.push_str(&value[start..end]);
                }
                out.push_str(piece);
                // THREAT[TM-DOS-059]: `&` multiplies the match, so check at
                // each one.
                if out.len() > Self::MAX_EXPANSION_RESULT_BYTES {
                    break;
                }
            }
            last = end;
            if out.len() > Self::MAX_EXPANSION_RESULT_BYTES {
                self.refuse_expansion_size();
                return value.to_string();
            }
        }
        out.push_str(&value[last..]);
        if out.len() > Self::MAX_EXPANSION_RESULT_BYTES {
            self.refuse_expansion_size();
            return value.to_string();
        }
        out
    }

    /// Byte ranges of the matches `replace_pattern` substitutes, or `None`
    /// when the search budget runs out (the value is then left unchanged).
    fn find_pattern_matches(
        &self,
        value: &str,
        pat: &str,
        anchor: PatternAnchor,
        global: bool,
    ) -> Option<Vec<(usize, usize)>> {
        let has_glob = Self::find_unescaped_char(pat, '*').is_some()
            || Self::find_unescaped_char(pat, '?').is_some()
            || Self::find_unescaped_char(pat, '[').is_some();
        let extglob = self.contains_unescaped_extglob(pat);
        // `shopt -s nocasematch` folds case in `${v/pat/rep}` (not in removal).
        let nocase = self.is_nocasematch();

        if !has_glob && !extglob && !nocase {
            let literal = Self::unescape_pattern_literal(pat);
            return Some(match anchor {
                PatternAnchor::Start if value.starts_with(&literal) => vec![(0, literal.len())],
                PatternAnchor::End if value.ends_with(&literal) => {
                    vec![(value.len() - literal.len(), value.len())]
                }
                PatternAnchor::Start | PatternAnchor::End => Vec::new(),
                PatternAnchor::None => {
                    let mut found = value.match_indices(literal.as_str());
                    if global {
                        found.map(|(i, m)| (i, i + m.len())).collect()
                    } else {
                        found
                            .next()
                            .map(|(i, m)| vec![(i, i + m.len())])
                            .unwrap_or_default()
                    }
                }
            });
        }

        let wide = self.wide_classes(value, pat)?;
        if !extglob && let Some(re) = pattern_regex::find(pat, &wide, anchor, nocase) {
            // THREAT[TM-DOS-127]: the regex crate matches in linear time and
            // the compiled program is size-capped, so a long value or pattern
            // cannot blow up the search.
            let mut ranges = Vec::new();
            let mut pos = 0;
            while pos <= value.len() {
                let Some(m) = re.find_at(value, pos) else {
                    break;
                };
                if m.start() == m.end() && anchor == PatternAnchor::None && !value.is_empty() {
                    // A translated glob only matches empty at the end of the
                    // value, where bash does not substitute.
                    break;
                }
                ranges.push((m.start(), m.end()));
                if !global || anchor != PatternAnchor::None || m.start() == m.end() {
                    break;
                }
                pos = m.end();
            }
            return Some(ranges);
        }

        let opts = glob::PatternOpts {
            nocase,
            ..self.shell_pattern_opts()
        };
        // The translated pattern runs in linear time per match; bash's own scan
        // is left for `!(...)` and for values too short to pay for compiling.
        if value.len() > pattern_regex::MIN_VALUE
            && let Some(ranges) =
                pattern_regex::find_longest(value, pat, &wide, anchor, global, opts)
        {
            return Some(ranges);
        }
        self.find_pattern_matches_glob(value, pat, anchor, global, opts)
    }

    /// Extglob fallback, bash's own scan: at each position take the longest
    /// match (an empty one counts, then one char is copied); never match at
    /// the end of a non-empty value. THREAT[TM-DOS-127]: capped at
    /// `MAX_GLOB_MATCH_CALLS` attempts.
    fn find_pattern_matches_glob(
        &self,
        value: &str,
        pat: &str,
        anchor: PatternAnchor,
        global: bool,
        opts: glob::PatternOpts,
    ) -> Option<Vec<(usize, usize)>> {
        const MAX_GLOB_MATCH_CALLS: usize = 10_000;
        let bounds: Vec<usize> = value
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(value.len()))
            .collect();
        let n = bounds.len() - 1;
        let mut calls = 0usize;
        let steps = std::cell::Cell::new(Self::MAX_GLOB_STEPS);
        let mut ranges = Vec::new();
        let mut s = 0;
        loop {
            if (s == n && n > 0) || s > n || (anchor == PatternAnchor::Start && s > 0) {
                break;
            }
            let mut found = None;
            let ends: Vec<usize> = if anchor == PatternAnchor::End {
                vec![n]
            } else {
                (s..=n).rev().collect()
            };
            for e in ends {
                calls += 1;
                if calls > MAX_GLOB_MATCH_CALLS {
                    return None;
                }
                let matched =
                    self.glob_match_steps(&value[bounds[s]..bounds[e]], pat, opts, 0, &steps);
                if steps.get() == 0 {
                    return None;
                }
                if matched {
                    found = Some(e);
                    break;
                }
            }
            match found {
                Some(e) => {
                    ranges.push((bounds[s], bounds[e]));
                    if !global || anchor != PatternAnchor::None {
                        break;
                    }
                    s = if e > s { e } else { s + 1 };
                }
                None => s += 1,
            }
        }
        Some(ranges)
    }

    /// Remove prefix/suffix pattern from value
    pub(super) fn remove_pattern(
        &self,
        value: &str,
        pattern: &str,
        prefix: bool,
        longest: bool,
    ) -> String {
        // Simple pattern matching with * glob
        if pattern.is_empty() {
            return value.to_string();
        }

        // A lone `*` matches the empty string (shortest) or everything
        // (longest), on either side: `${x#*}` and `${x%*}` keep `x` whole.
        if pattern == "*" {
            return if longest {
                String::new()
            } else {
                value.to_string()
            };
        }

        // The literal fast paths below handle one `*`. Anything else (`?`,
        // brackets, extglob, several stars) goes through glob_match.
        if Self::has_unescaped_char(pattern, '[')
            || Self::has_unescaped_char(pattern, '?')
            || self.contains_unescaped_extglob(pattern)
            || Self::find_unescaped_char(pattern, '*')
                .is_some_and(|star| Self::find_unescaped_char(&pattern[star + 1..], '*').is_some())
        {
            return self.remove_pattern_glob(value, pattern, prefix, longest);
        }

        let literal_pattern = Self::unescape_pattern_literal(pattern);

        if prefix {
            // Remove from beginning
            // Check if pattern contains *
            if let Some(star_pos) = Self::find_unescaped_char(pattern, '*') {
                let prefix_part = &pattern[..star_pos];
                let suffix_part = &pattern[star_pos + 1..];
                let prefix_part = Self::unescape_pattern_literal(prefix_part);
                let suffix_part = Self::unescape_pattern_literal(suffix_part);

                if prefix_part.is_empty() {
                    // Pattern is "*suffix" - find suffix and remove everything before it
                    if longest {
                        // Find last occurrence of suffix
                        if let Some(pos) = value.rfind(&suffix_part) {
                            return value[pos + suffix_part.len()..].to_string();
                        }
                    } else {
                        // Find first occurrence of suffix
                        if let Some(pos) = value.find(&suffix_part) {
                            return value[pos + suffix_part.len()..].to_string();
                        }
                    }
                } else if suffix_part.is_empty() {
                    // Pattern is "prefix*" - match prefix and any chars after
                    if let Some(rest) = value.strip_prefix(&prefix_part) {
                        if longest {
                            return String::new();
                        } else {
                            return rest.to_string();
                        }
                    }
                } else {
                    // Pattern is "prefix*suffix" - more complex matching
                    if let Some(rest) = value.strip_prefix(&prefix_part) {
                        if longest {
                            if let Some(pos) = rest.rfind(&suffix_part) {
                                return rest[pos + suffix_part.len()..].to_string();
                            }
                        } else if let Some(pos) = rest.find(&suffix_part) {
                            return rest[pos + suffix_part.len()..].to_string();
                        }
                    }
                }
            } else if let Some(rest) = value.strip_prefix(&literal_pattern) {
                return rest.to_string();
            }
        } else {
            // Remove from end (suffix)
            // Check if pattern contains *
            if let Some(star_pos) = Self::find_unescaped_char(pattern, '*') {
                let prefix_part = &pattern[..star_pos];
                let suffix_part = &pattern[star_pos + 1..];
                let prefix_part = Self::unescape_pattern_literal(prefix_part);
                let suffix_part = Self::unescape_pattern_literal(suffix_part);

                if suffix_part.is_empty() {
                    // Pattern is "prefix*" - find prefix and remove from there to end
                    if longest {
                        // Find first occurrence of prefix
                        if let Some(pos) = value.find(&prefix_part) {
                            return value[..pos].to_string();
                        }
                    } else {
                        // Find last occurrence of prefix
                        if let Some(pos) = value.rfind(&prefix_part) {
                            return value[..pos].to_string();
                        }
                    }
                } else if prefix_part.is_empty() {
                    // Pattern is "*suffix" - match any chars before suffix
                    if let Some(before) = value.strip_suffix(&suffix_part) {
                        if longest {
                            return String::new();
                        } else {
                            return before.to_string();
                        }
                    }
                } else {
                    // Pattern is "prefix*suffix" - more complex matching
                    if let Some(before_suffix) = value.strip_suffix(&suffix_part) {
                        if longest {
                            if let Some(pos) = before_suffix.find(&prefix_part) {
                                return value[..pos].to_string();
                            }
                        } else if let Some(pos) = before_suffix.rfind(&prefix_part) {
                            return value[..pos].to_string();
                        }
                    }
                }
            } else if let Some(before) = value.strip_suffix(&literal_pattern) {
                return before.to_string();
            }
        }

        value.to_string()
    }

    /// Remove prefix/suffix for patterns with brackets, extglob or several
    /// stars. Short values are matched directly, longer ones as a regex in
    /// linear time.
    pub(super) fn remove_pattern_glob(
        &self,
        value: &str,
        pattern: &str,
        prefix: bool,
        longest: bool,
    ) -> String {
        let opts = self.shell_pattern_opts();
        let cut = self.wide_classes(value, pattern).and_then(|wide| {
            let regex = (value.len() > pattern_regex::MIN_VALUE)
                .then(|| pattern_regex::removal_cut(value, pattern, &wide, prefix, longest, opts));
            regex
                .flatten()
                .or_else(|| self.removal_cut_glob(value, pattern, prefix, longest, opts))
        });
        match cut {
            Some(Some(at)) if prefix => value[at..].to_string(),
            Some(Some(at)) => value[..at].to_string(),
            Some(None) => value.to_string(),
            None => {
                self.refuse_pattern();
                value.to_string()
            }
        }
    }

    /// Where the removed part ends (prefix) or starts (suffix):
    /// `Some(None)` when nothing matches, `None` when the search budget ran
    /// out. THREAT[TM-DOS]: capped, since each candidate is a scan of its own.
    fn removal_cut_glob(
        &self,
        value: &str,
        pattern: &str,
        prefix: bool,
        longest: bool,
        opts: glob::PatternOpts,
    ) -> Option<Option<usize>> {
        const MAX_GLOB_MATCH_CALLS: usize = 10_000;
        let steps = std::cell::Cell::new(Self::MAX_GLOB_STEPS);
        let mut cuts: Vec<usize> = value
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(value.len()))
            .collect();
        // First match wins: shortest prefix, longest suffix from the left.
        if prefix == longest {
            cuts.reverse();
        }
        for (calls, at) in cuts.into_iter().enumerate() {
            if calls >= MAX_GLOB_MATCH_CALLS {
                return None;
            }
            let candidate = if prefix { &value[..at] } else { &value[at..] };
            let matched = self.glob_match_steps(candidate, pattern, opts, 0, &steps);
            if steps.get() == 0 {
                return None;
            }
            if matched {
                return Some(Some(at));
            }
        }
        Some(None)
    }
}

/// Every character backslash-escaped, so key readers take it as plain text.
fn escape_assoc_key(key: &str) -> String {
    key.chars().flat_map(|c| ['\\', c]).collect()
}

/// A piece of an operand whose expansions have run.
pub(super) enum OperandPart {
    /// Text from the script, with quote marks (see `parse_marked_operand`).
    Literal(String),
    /// What an expansion gave.
    Value(String),
}

/// An operand expanded ahead of the sync code that applies the operator.
pub(super) struct PreparedOperand {
    /// The text that stands for this operand in the rewritten part.
    name: String,
    parts: Arc<Vec<OperandPart>>,
    quote_mark: Option<char>,
    force_quoted: bool,
    _leases: Vec<crate::limits::ExecutionBudgetLease>,
}

/// Whether arithmetic text assigns: `b=2`, `i+=1`, `i++`, `--i`.
fn arith_has_side_effect(expr: &str) -> bool {
    if expr.contains("++") || expr.contains("--") {
        return true;
    }
    let b = expr.as_bytes();
    b.iter().enumerate().any(|(i, &c)| {
        c == b'='
            && b.get(i + 1) != Some(&b'=')
            && !matches!(
                i.checked_sub(1).map(|j| b[j]),
                Some(b'=' | b'!' | b'<' | b'>')
            )
            || c == b'=' && i >= 2 && matches!(&b[i - 2..i], b"<<" | b">>")
    })
}

#[cfg(test)]
mod expansion_charge_tests {
    use super::*;

    fn word(quoted: bool, has_unquoted_glob: bool) -> Word {
        Word {
            parts: Vec::new(),
            quoted,
            has_unquoted_glob,
            part_quoted: Vec::new(),
            raw: None,
        }
    }

    /// THREAT[TM-DOS-115]: the budget charge must equal what actually gets
    /// appended. If these drift, a substitution is under-charged and the
    /// live-byte cap stops bounding it.
    #[test]
    fn appended_len_matches_what_append_writes() {
        let values = [
            "",
            "plain text",
            "*?[]{}@!+()|\\",
            "mixed *glob* and text",
            "unicode: héllo → 世界 *",
            "\\\\already\\\\escaped",
            "trailing backslash \\",
        ];
        for quoted in [false, true] {
            for has_unquoted_glob in [false, true] {
                for part_quoted in [Vec::new(), vec![true, false], vec![false, true]] {
                    let mut w = word(quoted, has_unquoted_glob);
                    w.part_quoted = part_quoted;
                    for idx in 0..2 {
                        for value in values {
                            let mut appended = BudgetedString::new(None).unwrap();
                            Interpreter::append_expansion_for_word(
                                &mut appended,
                                &w,
                                Interpreter::part_is_quoted(&w, idx),
                                value,
                            )
                            .unwrap();
                            assert_eq!(
                                Interpreter::expansion_appended_len(
                                    &w,
                                    Interpreter::part_is_quoted(&w, idx),
                                    value
                                ),
                                appended.len(),
                                "charge != appended for {value:?} \
                         (quoted={quoted}, has_unquoted_glob={has_unquoted_glob})"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Where `${var/pattern/rep}` must match.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternAnchor {
    None,
    Start,
    End,
}
