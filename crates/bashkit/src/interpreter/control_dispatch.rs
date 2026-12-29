//! One definition of shell orchestration for ordinary and prepared execution.
//! Keep output accumulation on the budgeted helpers in both dispatch modes;
//! moving control flow must not bypass capture caps or live-storage leases.
#[cfg(feature = "experimental_execution_plan")]
use super::*;

macro_rules! control_body {
    (plain, $shell:ident, $commands:expr, $index:expr) => {
        $shell.execute_command_sequence($commands)
    };
    (prepared, $shell:ident, $commands:expr, $index:expr, $prepared:ident) => {
        $prepared.sequence($shell, $commands, $index, false)
    };
}
macro_rules! control_condition {
    (plain, $shell:ident, $commands:expr, $index:expr) => {
        $shell.execute_condition_sequence($commands)
    };
    (prepared, $shell:ident, $commands:expr, $index:expr, $prepared:ident) => {
        $prepared.sequence($shell, $commands, $index, true)
    };
}
macro_rules! control_clause {
    (plain, $shell:ident, $source:expr, $index:expr, $writes:expr) => {{
        let text = $shell.arith_for_expr($source).await?;
        if $writes {
            $shell.execute_arithmetic_with_side_effects(&text)
        } else {
            $shell.evaluate_arithmetic(&text)
        }
    }};
    (prepared, $shell:ident, $source:expr, $index:expr, $writes:expr, $prepared:ident) => {
        $shell
            .evaluate_prepared_for_clause($source, $prepared.clause($index), $writes)
            .await?
    };
}
/// An error in a `for ((;;))` clause ends the loop.
macro_rules! end_failed_clause {
    ($shell:ident, $acc:ident) => {
        if let Some(mut failed) = $shell.take_failed_clause() {
            // The loop's output so far may have been streamed.
            $shell
                .maybe_emit_output(&failed.stdout, &failed.stderr, $shell.output_emit_count)
                .await?;
            $acc.append_output(&mut failed, &$shell.execution_budget)?;
            return Ok(ExecResult {
                exit_code: failed.exit_code,
                control_flow: failed.control_flow,
                errexit_suppressed: true,
                ..$acc.finish()
            });
        }
    };
}
macro_rules! control_compound {
    (plain, $shell:ident, $compound:ident) => {
        $shell.execute_compound($compound)
    };
    (prepared, $shell:ident, $compound:ident, $prepared:ident) => {
        $shell.execute_control_compound($compound, $prepared)
    };
}

macro_rules! sequence_yield {
    (plain, $shell:ident) => {};
    (prepared, $shell:ident) => {
        if $shell.counters.commands > 0
            && $shell.counters.commands.is_multiple_of(64)
            && $shell.execution_output().is_none()
        {
            crate::execution::yield_once().await;
        }
    };
}

macro_rules! sequence_body {
    ($kind:ident, $shell:ident, $commands:ident, $check_errexit:ident $(, $prepared:ident)?) => {{
        let mut stdout = crate::StreamData::new();
        let mut stderr = crate::StreamData::new();
        let mut exit_code = 0;
        let mut last_errexit_suppressed = false;

        for (_index, command) in $commands.iter().enumerate() {
            sequence_yield!($kind, $shell);
            let emit_before = $shell.output_emit_count;
            let mut result = list_command!($kind, $shell, command, _index $(, $prepared)?).await?;
            if $shell.merge_stderr {
                $shell.merge_stderr_into_stdout(&mut result)?;
            }
            $shell.reap_coprocs();
            $shell.maybe_emit_output(&result.stdout, &result.stderr, emit_before)
                .await?;
            if $shell.retain_streamed_output() {
                $shell.append_output(&mut stdout, &mut stderr, &mut result.stdout, &mut result.stderr, false)?;
            }
            exit_code = result.exit_code;
            $shell.last_exit_code = exit_code;

            // Propagate control flow
            if result.control_flow != ControlFlow::None {
                return Ok(ExecResult {
                    stdout,
                    stderr,
                    exit_code,
                    control_flow: result.control_flow,
                    ..Default::default()
                });
            }

            // Check for errexit (set -e) if enabled.
            // Suppression is decided by the callee and surfaced through
            // result.errexit_suppressed (e.g. AND-OR lists).
            let suppress = result.errexit_suppressed;
            if $check_errexit && $shell.errexit_active() && exit_code != 0 && !suppress {
                $shell.ending.unwinds &= !$shell.ending.in_function;
                $shell.ending.errexit_failed = true;
                // A function that ends the shell does so with all redirects.
                return Ok(ExecResult {
                    stdout,
                    stderr,
                    exit_code,
                    control_flow: ControlFlow::None,
                    ..Default::default()
                });
            }
            last_errexit_suppressed = suppress && exit_code != 0;
        }

        Ok(ExecResult {
            stdout,
            stderr,
            exit_code,
            control_flow: ControlFlow::None,
            errexit_suppressed: last_errexit_suppressed,
            ..Default::default()
        })
    }};
}

macro_rules! arithmetic_for_body {
    ($kind:ident, $shell:ident, $arith_for:ident $(, $prepared:ident)?) => {{
        let mut acc = state::LoopAccumulator::new($shell.retain_streamed_output());
        // DEBUG output of the clauses (bash runs it before each one), put
        // ahead of the next body's output or the loop's result.
        let mut debug: Option<Box<DebugTrapOutput>> = None;

        // Execute initialization
        if !$arith_for.init.is_empty() {
            if $shell.has_debug_trap() {
                $shell.current_line = $shell.line_at($arith_for.span.line());
                Self::absorb_debug(&mut debug, $shell.debug_trap_now().await);
                if let Some(r) = DebugTrapOutput::exit_result(&mut debug) {
                    return Ok(r);
                }
            }
            control_clause!($kind, $shell, &$arith_for.init, 0, true $(, $prepared)?);
            end_failed_clause!($shell, acc);
        }

        $shell.counters.enter_loop();
        let result = async {
            loop {
                // Check loop iteration limit
                $shell.counters.tick_loop(&$shell.limits)?;

                // Check condition (if empty, always true)
                // The clauses see the `for` line, not the body's last one.
                let for_line = $shell.line_at($arith_for.span.line());
                $shell.current_line = for_line;
                if $shell.has_debug_trap() {
                    Self::absorb_debug(&mut debug, $shell.debug_trap_now().await);
                    if let Some(r) = DebugTrapOutput::exit_result(&mut debug) {
                        return Ok(r);
                    }
                }
                if !$arith_for.condition.is_empty() {
                    let cond_result = control_clause!($kind, $shell, &$arith_for.condition, 1, false $(, $prepared)?);
                    end_failed_clause!($shell, acc);
                    if cond_result == 0 {
                        break;
                    }
                }

                // Execute body
                let emit_before = $shell.output_emit_count;
                let result = control_body!($kind, $shell, &$arith_for.body, 0 $(, $prepared)?).await;
                let result = DebugTrapOutput::prepend_opt(debug.take(), result)?;
                $shell.maybe_emit_output(&result.stdout, &result.stderr, emit_before)
                    .await?;
                let should_errexit = $shell.errexit_active()
                    && result.exit_code != 0
                    && result.control_flow == ControlFlow::None
                    && !result.errexit_suppressed;
                match acc.accumulate(result, &$shell.execution_budget)? {
                    state::LoopAction::None | state::LoopAction::Continue => {
                        if should_errexit {
                            return Ok(acc.finish());
                        }
                    }
                    state::LoopAction::Break => break,
                    state::LoopAction::Exit(r) => return Ok(*r),
                }

                // Execute step
                if !$arith_for.step.is_empty() {
                    $shell.current_line = for_line;
                    if $shell.has_debug_trap() {
                        Self::absorb_debug(&mut debug, $shell.debug_trap_now().await);
                        if let Some(r) = DebugTrapOutput::exit_result(&mut debug) {
                            return Ok(r);
                        }
                    }
                    control_clause!($kind, $shell, &$arith_for.step, 2, true $(, $prepared)?);
                    end_failed_clause!($shell, acc);
                }
            }

            // The final step/false-condition traps follow every completed
            // body. Preserve that order in buffered execution too; prepending
            // them to the finished loop moves them ahead of its first output.
            if let Some(debug) = debug.take() {
                acc.append_output(&mut ExecResult {
                    stdout: debug.stdout,
                    stderr: debug.stderr,
                    ..Default::default()
                }, &$shell.execution_budget)?;
            }
            Ok(acc.finish())
        }
        .await;
        $shell.counters.exit_loop();
        result
    }};
}

macro_rules! for_body {
    ($kind:ident, $shell:ident, $for_cmd:ident $(, $prepared:ident)?) => {{
        // Validate for-loop variable name (bash rejects invalid names at runtime, exit 1)
        if !is_valid_var_name(&$for_cmd.variable) {
            return Ok(ExecResult::err(
                $shell.diag(format!("`{}': not a valid identifier\n", $for_cmd.variable)),
                1,
            ));
        }

        let mut acc = state::LoopAccumulator::new($shell.retain_streamed_output());

        // Get iteration values: expand fields, then apply brace/glob expansion
        let values: Vec<String> = if let Some(words) = &$for_cmd.words {
            let mut vals = Vec::new();
            for w0 in words {
                // Brace expansion runs first, on the unexpanded word.
                let braced = $shell.brace_expand_word(w0);
                for w in braced.as_deref().unwrap_or(std::slice::from_ref(w0)) {
                    let condition = std::mem::take(&mut $shell.condition_sequence_depth);
                    let fields = $shell.expand_word_to_glob_fields(w).await;
                    $shell.condition_sequence_depth = condition;
                    $shell.finish_expansion()?;
                    let (fields, escaped) = fields?;

                    // Quoted words skip brace/glob expansion — unless the
                    // word has unquoted glob chars (e.g. `"$var"*.ext`)
                    if w.quoted && !w.has_unquoted_glob {
                        vals.extend(fields);
                        continue;
                    }

                    for expanded in fields {
                        for item in [expanded] {
                            match $shell
                                .expand_glob_item(&item, escaped)
                                .await
                            {
                                Ok(items) => vals.extend(items),
                                Err(pat) => {
                                    // As for a simple command: the line ends.
                                    return Err(crate::error::Error::LineAbort(
                                        $shell.diag(format!("no match: {pat}\n")),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            vals
        } else {
            // No words specified - iterate over positional parameters ($@)
            $shell.call_stack
                .last()
                .map(|frame| frame.positional.clone())
                .unwrap_or_default()
        };

        $shell.counters.enter_loop();
        let result = async {
            for value in values {
                // Check loop iteration limit
                $shell.counters.tick_loop(&$shell.limits)?;

                // Set loop variable (respects nameref). `value` is moved
                // straight into `set_variable` — previously we cloned it
                // even though `values` already owned the String for us.
                // A nameref control variable is re-pointed at each word
                // (bash: `declare -n r; for r in a b` binds r to a, then b).
                if $shell.scoped.namerefs.contains_key(&$for_cmd.variable)
                    && declare::valid_nameref_target(&value)
                {
                    $shell.set_nameref(&$for_cmd.variable, value);
                } else {
                    $shell.set_variable($for_cmd.variable.clone(), value);
                }

                // DEBUG runs for each round, at the `for` line.
                let mut debug = if $shell.has_debug_trap() {
                    $shell.current_line = $shell.line_at($for_cmd.span.line());
                    $shell.debug_trap_now().await
                } else {
                    None
                };
                if let Some(r) = DebugTrapOutput::exit_result(&mut debug) {
                    return Ok(r);
                }

                // Execute body
                let emit_before = $shell.output_emit_count;
                let result = control_body!($kind, $shell, &$for_cmd.body, 0 $(, $prepared)?).await;
                let result = DebugTrapOutput::prepend_opt(debug, result)?;
                $shell.maybe_emit_output(&result.stdout, &result.stderr, emit_before)
                    .await?;
                let should_errexit = $shell.errexit_active()
                    && result.exit_code != 0
                    && result.control_flow == ControlFlow::None
                    && !result.errexit_suppressed;
                match acc.accumulate(result, &$shell.execution_budget)? {
                    state::LoopAction::None => {
                        if should_errexit {
                            return Ok(acc.finish());
                        }
                    }
                    state::LoopAction::Break => break,
                    state::LoopAction::Continue => continue,
                    state::LoopAction::Exit(r) => return Ok(*r),
                }
            }

            Ok(acc.finish())
        }
        .await;
        $shell.counters.exit_loop();
        result
    }};
}

macro_rules! condition_loop_body {
    ($kind:ident, $shell:ident, $condition:ident, $body:ident, $break_on_zero:ident $(, $prepared:ident)?) => {{
        let mut acc = state::LoopAccumulator::new($shell.retain_streamed_output());

        $shell.counters.enter_loop();
        let result = async {
            loop {
                // Check loop iteration limit
                $shell.counters.tick_loop(&$shell.limits)?;

                // Check $condition (no errexit - conditions are expected to fail)
                let emit_before_cond = $shell.output_emit_count;
                let mut condition_result = control_condition!($kind, $shell, $condition, 0 $(, $prepared)?).await?;
                // Condition commands produce visible output (e.g., `while cat <<EOF; do ... done`)
                $shell.maybe_emit_output(
                    &condition_result.stdout,
                    &condition_result.stderr,
                    emit_before_cond,
                )
                .await?;
                acc.append_output(&mut condition_result, &$shell.execution_budget)?;
                // `while break; do` leaves the loop from its $condition.
                if condition_result.control_flow != ControlFlow::None {
                    match acc.accumulate(ExecResult {
                        exit_code: condition_result.exit_code,
                        control_flow: condition_result.control_flow,
                        ..Default::default()
                    }, &$shell.execution_budget)? {
                        state::LoopAction::None => {}
                        state::LoopAction::Break => break,
                        state::LoopAction::Continue => continue,
                        state::LoopAction::Exit(r) => return Ok(*r),
                    }
                }
                let should_break = if $break_on_zero {
                    condition_result.exit_code == 0
                } else {
                    condition_result.exit_code != 0
                };
                if should_break {
                    break;
                }

                // Execute $body
                let emit_before = $shell.output_emit_count;
                let result = control_body!($kind, $shell, $body, 1 $(, $prepared)?).await?;
                $shell.maybe_emit_output(&result.stdout, &result.stderr, emit_before)
                    .await?;
                let should_errexit = $shell.errexit_active()
                    && result.exit_code != 0
                    && result.control_flow == ControlFlow::None
                    && !result.errexit_suppressed;
                match acc.accumulate(result, &$shell.execution_budget)? {
                    state::LoopAction::None => {
                        if should_errexit {
                            return Ok(acc.finish());
                        }
                    }
                    state::LoopAction::Break => break,
                    state::LoopAction::Continue => continue,
                    state::LoopAction::Exit(r) => return Ok(*r),
                }
            }

            Ok(acc.finish())
        }
        .await;
        $shell.counters.exit_loop();
        result
    }};
}

macro_rules! if_body {
    ($kind:ident, $shell:ident, $if_cmd:ident $(, $prepared:ident)?) => {{
        // Accumulate stdout/stderr from all condition evaluations
        let mut cond_stdout = crate::StreamData::new();
        let mut cond_stderr = crate::StreamData::new();

        // Execute condition (no errexit checking - conditions are expected to fail)
        let mut condition_result = control_condition!($kind, $shell, &$if_cmd.condition, 0 $(, $prepared)?).await?;
        $shell.append_output(&mut cond_stdout, &mut cond_stderr, &mut condition_result.stdout, &mut condition_result.stderr, false)?;
        // `exit`/`return`/`break` (or a fatal expansion error) inside the
        // condition ends the `if` with that control flow.
        if condition_result.control_flow != ControlFlow::None {
            return Ok(ExecResult {
                stdout: cond_stdout,
                stderr: cond_stderr,
                exit_code: condition_result.exit_code,
                control_flow: condition_result.control_flow,
                ..Default::default()
            });
        }

        if condition_result.exit_code == 0 {
            // Condition succeeded, execute then branch
            let mut result = control_body!($kind, $shell, &$if_cmd.then_branch, 1 $(, $prepared)?).await?;
            $shell.append_output(&mut cond_stdout, &mut cond_stderr, &mut result.stdout, &mut result.stderr, false)?;
            result.stdout = cond_stdout;
            result.stderr = cond_stderr;
            return Ok(result);
        }

        // Check elif branches
        for (_index, (elif_condition, elif_body)) in $if_cmd.elif_branches.iter().enumerate() {
            let mut elif_result = control_condition!($kind, $shell, elif_condition, 2 + _index * 2 $(, $prepared)?).await?;
            $shell.append_output(&mut cond_stdout, &mut cond_stderr, &mut elif_result.stdout, &mut elif_result.stderr, false)?;
            if elif_result.control_flow != ControlFlow::None {
                return Ok(ExecResult {
                    stdout: cond_stdout,
                    stderr: cond_stderr,
                    exit_code: elif_result.exit_code,
                    control_flow: elif_result.control_flow,
                    ..Default::default()
                });
            }

            if elif_result.exit_code == 0 {
                let mut result = control_body!($kind, $shell, elif_body, 3 + _index * 2 $(, $prepared)?).await?;
                $shell.append_output(&mut cond_stdout, &mut cond_stderr, &mut result.stdout, &mut result.stderr, false)?;
                result.stdout = cond_stdout;
                result.stderr = cond_stderr;
                return Ok(result);
            }
        }

        // Execute else branch if present
        if let Some(else_branch) = &$if_cmd.else_branch {
            let mut result = control_body!($kind, $shell, else_branch, 2 + $if_cmd.elif_branches.len() * 2 $(, $prepared)?).await?;
            $shell.append_output(&mut cond_stdout, &mut cond_stderr, &mut result.stdout, &mut result.stderr, false)?;
            result.stdout = cond_stdout;
            result.stderr = cond_stderr;
            return Ok(result);
        }

        // No branch executed, return condition output with success exit code
        Ok(ExecResult {
            stdout: cond_stdout,
            stderr: cond_stderr,
            exit_code: 0,
            ..Default::default()
        })
    }};
}

macro_rules! compound_redirect_body {
    ($kind:ident, $shell:ident, $compound:ident, $redirects:ident $(, $prepared:ident)?) => {{
        Box::pin(async move {
            let end_line = (!$redirects.is_empty())
                .then(|| Self::compound_end_line($compound))
                .flatten();
            if let Some(line) = end_line {
                $shell.current_line = line;
            }
            // Process input redirections before executing $compound.
            let stdin_setup = match $shell
                .process_input_redirections(
                    None,
                    $redirects,
                    InputUse {
                        share: true,
                        parts: InParts::Shared,
                        ..InputUse::of(StdinDemand::All)
                    },
                )
                .await
            {
                Ok(s) => s,
                Err(crate::error::Error::CommandFailure(msg)) => {
                    $shell.compound_redirect_failed = true;
                    return Ok(ExecResult::err(msg, 1));
                }
                Err(e) => return Err(e),
            };
            let stdin = stdin_setup.stdin;
            // An input of its own replaces the whole stdin: the body must
            // not read on into the enclosing pipe once it is used up.
            let stdin_scope = match stdin_setup.shared {
                Some(fd) => Some(StdinScope::Own(std::mem::replace(
                    &mut $shell.stdin,
                    fd.source.clone(),
                ))),
                None => stdin.map(|stdin| $shell.enter_own_stdin(Some(stdin))),
            };

            let mut region = match $shell.enter_output_region($redirects).await {
                Ok(Ok(region)) => region,
                failed => {
                    if let Some(scope) = stdin_scope {
                        $shell.leave_stdin(scope);
                    }
                    $shell.output_routed = false;
                    $shell.compound_redirect_failed = true;
                    return Ok(failed?.err().unwrap_or_default());
                }
            };

            let live = $shell.begin_live_region(&mut region);
            let body = control_compound!($kind, $shell, $compound $(, $prepared)?);
            let mut result = match &live {
                Some(live) => Box::pin(live.run(body)).await,
                None => body.await,
            };
            let passed_on = $shell.end_live_region(live, &mut region, &mut result);
            if !$redirects.is_empty() {
                let fails = !matches!($compound, CompoundCommand::Subshell(_));
                $shell.run_exit_trap_in_place(&mut result, fails).await;
            }
            let output = $shell.leave_output_region(region, &mut result);
            if let Some(scope) = stdin_scope {
                $shell.leave_stdin(scope);
            }
            let result = result?;
            if $redirects.is_empty() {
                Ok(result)
            } else {
                if let Some(line) = end_line {
                    $shell.current_line = line;
                }
                let result = $shell.write_region_output(result, output).await;
                $shell.output_routed = false;
                $shell.end_passed_on(passed_on, result?).await
            }
        })
    }};
}

#[cfg(feature = "experimental_execution_plan")]
impl Interpreter {
    pub(super) async fn execute_prepared_sequence(
        &mut self,
        commands: &[Command],
        condition: bool,
        prepared: script_plan::PreparedCommands<'_, '_>,
    ) -> Result<ExecResult> {
        self.condition_sequence_depth += usize::from(condition);
        let check_errexit = !condition;
        let result =
            async { sequence_body!(prepared, self, commands, check_errexit, prepared) }.await;
        self.condition_sequence_depth -= usize::from(condition);
        result
    }

    pub(super) fn execute_prepared_compound<'a>(
        &'a mut self,
        compound: &'a CompoundCommand,
        redirects: &'a [Redirect],
        prepared: script_plan::PreparedControl<'a, 'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExecResult>> + Send + 'a>> {
        Box::pin(async move {
            let shell = &mut *self;
            compound_redirect_body!(prepared, shell, compound, redirects, prepared).await
        })
    }

    pub(super) async fn execute_control_compound(
        &mut self,
        compound: &CompoundCommand,
        prepared: script_plan::PreparedControl<'_, '_>,
    ) -> Result<ExecResult> {
        let is_loop = matches!(
            compound,
            CompoundCommand::For(_)
                | CompoundCommand::ArithmeticFor(_)
                | CompoundCommand::While(_)
                | CompoundCommand::Until(_)
        );
        self.loop_depth += usize::from(is_loop);
        let result = async {
            match compound {
                CompoundCommand::BraceGroup(commands) => {
                    prepared.sequence(self, commands, 0, false).await
                }
                CompoundCommand::For(for_cmd) => {
                    for_body!(prepared, self, for_cmd, prepared)
                }
                CompoundCommand::ArithmeticFor(arith_for) => {
                    arithmetic_for_body!(prepared, self, arith_for, prepared)
                }
                CompoundCommand::While(_) | CompoundCommand::Until(_) => {
                    let (condition, body, break_on_zero) = match compound {
                        CompoundCommand::While(w) => {
                            (w.condition.as_slice(), w.body.as_slice(), false)
                        }
                        CompoundCommand::Until(w) => {
                            (w.condition.as_slice(), w.body.as_slice(), true)
                        }
                        _ => unreachable!(),
                    };
                    condition_loop_body!(prepared, self, condition, body, break_on_zero, prepared)
                }
                CompoundCommand::If(if_cmd) => {
                    if_body!(prepared, self, if_cmd, prepared)
                }
                _ => unreachable!("prepared compound kind"),
            }
        }
        .await;
        self.loop_depth -= usize::from(is_loop);
        result
    }

    pub(super) async fn evaluate_prepared_for_clause(
        &mut self,
        source: &str,
        expression: Option<&arithmetic::program::Expression<'_>>,
        writes: bool,
    ) -> Result<i64> {
        if let Some(expression) = expression
            && script_plan::native_context(self)
            && expression
                .names()
                .all(|name| script_plan::plain_variable(self, name))
        {
            return Ok(match self.evaluate_program_expression(expression, writes) {
                Ok(value) => value,
                Err(message) => {
                    self.record_arith_error(message);
                    0
                }
            });
        }
        let text = self.arith_for_expr(source).await?;
        Ok(if writes {
            self.execute_arithmetic_with_side_effects(&text)
        } else {
            self.evaluate_arithmetic(&text)
        })
    }
}

#[cfg(feature = "experimental_execution_plan")]
impl Interpreter {
    #[inline]
    pub(super) fn execution_plan_enabled(&self) -> bool {
        #[cfg(feature = "experimental_plan_benchmark_control")]
        return self
            .current_execution_extensions()
            .get::<crate::ExperimentalPlanBenchmarkControl>()
            .and_then(|mode| {
                mode.try_with(|mode| matches!(mode, crate::ExperimentalPlanBenchmarkControl::Auto))
                    .ok()
            })
            .unwrap_or(true);
        #[cfg(not(feature = "experimental_plan_benchmark_control"))]
        true
    }

    pub(super) fn execute_planned_function_body<'a>(
        &'a mut self,
        body: &'a Command,
    ) -> command_dispatch::CommandFuture<'a> {
        // Tiny ordinary functions keep the original single boxed command
        // future. Only profitable bodies allocate a compiler-owned frame.
        let mut weight = 0;
        if !self.execution_plan_enabled() || !script_plan::worthwhile(body, &mut weight, 0) {
            return self.execute_command(body);
        }
        Box::pin(async move {
            // The definition stays borrowed through this invocation. Errors
            // return through the caller's normal function-frame cleanup.
            let plan = script_plan::ScriptPlan::compile_commands(
                std::slice::from_ref(body),
                &self.execution_budget,
            )?;
            self.execute_command_with_program(body, plan.as_ref().and_then(|plan| plan.command(0)))
                .await
        })
    }
}
