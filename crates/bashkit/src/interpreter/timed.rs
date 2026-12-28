//! `timeout DURATION cmd`: run a command and drop it when its time is up.
//!
//! Decisions:
//! - Bash runs the command as a process of its own, so what it wrote before it
//!   was stopped has reached its reader. Output here is returned at the end of
//!   a command instead, which a dropped command never reaches. When nothing
//!   takes the output live (`$( )`, a redirect, plain `exec()`), the command
//!   runs like a pipeline stage and this side collects what it writes.
//! - A command dropped halfway leaves the shell inside whatever it had
//!   entered: a child shell for a script, a pipeline stage, a redirected
//!   region. The state is restored from a snapshot, as for a subshell.

use super::*;
use std::sync::Mutex as StdMutex;

/// Output taken from a command that may be dropped.
pub(crate) type Collected = Arc<StdMutex<ExecResult>>;

/// Where the shell is, beyond what a subshell snapshot holds: each of these is
/// put back by the code that changed it, which a dropped command never does.
struct Place {
    call_stack: Vec<CallFrame>,
    bash_sources: usize,
    function_depth: usize,
    subshell_depth: usize,
    source_depth: usize,
    script_depth: usize,
    c_string_depth: usize,
    child_shell_depth: usize,
    loop_depth: usize,
    return_depth: usize,
    trap_nesting: usize,
    in_trap: bool,
    err_trap_skip_stage: bool,
    errexit_fired: bool,
    assign_error_abort: bool,
    temp_path: bool,
    merge_stderr: bool,
    output_routed: bool,
    nofork: Arc<NoforkScope>,
    nofork_now: bool,
    held_stderr: usize,
    own_stderr: crate::StreamData,
    proc_subs: usize,
    current_line: usize,
    // Words being expanded.
    reentry_depth: usize,
    operand_tilde: bool,
    operand_expand_depth: usize,
    operand_outer_unquoted: bool,
    operand_replacement: bool,
    operand_text: bool,
    operand_in_pattern: bool,
    pattern_word: bool,
    fields_for_glob: bool,
    glob_fields_escaped: bool,
    decl_operand_fields: bool,
    expanded_element: Option<(String, String)>,
}

/// What `run_with_timeout` replaced to collect output.
struct Replaced {
    callback: Option<OutputCallback>,
    pipe_out: Option<Arc<pipe::Pipe>>,
    stage_command: Option<usize>,
    counts: (u64, usize, usize),
    collects_output: bool,
}

impl Interpreter {
    /// `None`: the time was up. The output is what the command wrote so far.
    pub(super) async fn run_with_timeout(
        &mut self,
        duration: std::time::Duration,
        command: &Command,
        stdin: Option<crate::StreamData>,
    ) -> Result<(ExecResult, bool)> {
        let snapshot = self.snapshot_subshell_state();
        let place = self.place();
        let outer_stdin = self.stdin.clone();

        let budget = self.execution_budget.clone();
        let collected = Collected::default();
        let outer_cut = self.cut_stderr.replace(Arc::clone(&collected));
        // In a pipeline stage stdout is live and stderr is not.
        let in_stage = self.output_callback.is_some() && self.pipe_out.is_some();
        let stage_callback = in_stage
            .then(|| self.output_callback.replace(self.stderr_sink(&collected)))
            .flatten();
        // A redirect, `$( )` or a pipeline stage sets the callback aside while
        // it runs, and would drop it with the command: lend a copy instead.
        let live_callback = (!in_stage).then(|| self.lend_callback()).flatten();
        let collector = match self.output_callback {
            Some(_) => None,
            None => {
                let pipe = pipe::Pipe::new_admitted(&budget)?;
                Some((self.collect_output(&pipe, &collected), pipe))
            }
        };
        let feed = collector.as_ref().map(|(_, pipe)| Arc::clone(pipe));

        let stdin_scope = self.enter_stdin(stdin);
        let timer = self.timer.clone();
        let outcome = {
            let run = async {
                let _end = feed.clone().map(pipe::WriteEnd);
                self.execute_command(command).await
            };
            let drain = async {
                if let Some(pipe) = &feed {
                    loop {
                        let chunk = pipe.read_some().await;
                        if chunk.is_empty() {
                            break;
                        }
                        append(&collected, &chunk, &budget)?;
                    }
                }
                Ok::<_, crate::Error>(())
            };
            timer
                .timeout(duration, async {
                    let (result, drained) = futures_util::future::join(run, drain).await;
                    drained.and(result)
                })
                .await
        };
        self.cut_stderr = outer_cut;
        self.leave_stdin(stdin_scope);
        self.stdin = outer_stdin.clone();

        let timed_out = outcome.is_err();
        if timed_out {
            self.reconcile_cancelled_execution_state(
                place.call_stack.len(),
                place.bash_sources,
                place.function_depth,
                outer_stdin,
            );
            self.restore_subshell_state(snapshot);
            self.return_to(place);
            self.builtin_stdin_pipe = None;
            self.builtin_stdout_pipe = None;
            self.builtin_stdin_consumed = None;
        }
        if stage_callback.is_some() {
            self.output_callback = stage_callback;
        }
        if let Some(lent) = live_callback {
            self.output_callback = lent.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        let take_seen =
            || std::mem::take(&mut *collected.lock().unwrap_or_else(|e| e.into_inner()));
        let Some((replaced, pipe)) = collector else {
            // Stdout was written live: whoever reads it has it.
            return match outcome {
                Ok(result) => Ok((result?, false)),
                Err(_) => Ok((take_seen(), true)),
            };
        };
        let sent = self.output_stream_stdout_bytes;
        self.output_callback = replaced.callback;
        self.pipe_out = replaced.pipe_out;
        self.stream_stdout_command = replaced.stage_command;
        self.collects_output = replaced.collects_output;
        (
            self.output_emit_count,
            self.output_stream_stdout_bytes,
            self.output_stream_stderr_bytes,
        ) = replaced.counts;

        let mut seen = take_seen();
        let Ok(result) = outcome else {
            // Written between the last read and the end.
            let rest = pipe.take_all();
            seen.stdout
                .try_append(&crate::StreamData::from(rest), usize::MAX, &budget)?;
            return Ok((seen, true));
        };
        let mut result = result?;
        if result.stdout.len() > sent {
            let rest = crate::StreamData::from(&result.stdout.as_bytes()[sent..]);
            seen.stdout.try_append(&rest, usize::MAX, &budget)?;
        }
        if !seen.stdout.is_empty() || sent > 0 {
            result.stdout = seen.stdout;
        }
        Ok((result, false))
    }

    fn place(&self) -> Place {
        Place {
            call_stack: self.call_stack.clone(),
            bash_sources: self.bash_source_stack.len(),
            function_depth: self.counters.function_depth,
            subshell_depth: self.counters.subshell_depth,
            source_depth: self.source_depth,
            script_depth: self.script_depth,
            c_string_depth: self.c_string_depth,
            child_shell_depth: self.child_shell_depth,
            loop_depth: self.loop_depth,
            return_depth: self.return_depth,
            trap_nesting: self.trap_nesting,
            in_trap: self.in_trap,
            err_trap_skip_stage: self.err_trap_skip_stage,
            errexit_fired: self.errexit_fired,
            assign_error_abort: self.assign_error_abort,
            temp_path: self.temp_path,
            merge_stderr: self.merge_stderr,
            output_routed: self.output_routed,
            nofork: Arc::clone(&self.nofork),
            nofork_now: self.nofork_now,
            held_stderr: self.subst_stderr_held.len(),
            own_stderr: self.own_stderr.clone(),
            proc_subs: self.deferred_proc_subs.len(),
            current_line: self.current_line,
            reentry_depth: self.reentry_depth,
            operand_tilde: self.operand_tilde,
            operand_expand_depth: self.operand_expand_depth,
            operand_outer_unquoted: self.operand_outer_unquoted,
            operand_replacement: self.operand_replacement,
            operand_text: self.operand_text,
            operand_in_pattern: self.operand_in_pattern,
            pattern_word: self.pattern_word,
            fields_for_glob: self.fields_for_glob,
            glob_fields_escaped: self.glob_fields_escaped,
            decl_operand_fields: self.decl_operand_fields,
            expanded_element: self.expanded_element.clone(),
        }
    }

    /// The function depth and `BASH_SOURCE` are already reconciled.
    fn return_to(&mut self, place: Place) {
        self.call_stack = place.call_stack;
        self.counters.subshell_depth = place.subshell_depth;
        self.source_depth = place.source_depth;
        self.script_depth = place.script_depth;
        self.c_string_depth = place.c_string_depth;
        self.child_shell_depth = place.child_shell_depth;
        self.loop_depth = place.loop_depth;
        self.return_depth = place.return_depth;
        self.trap_nesting = place.trap_nesting;
        self.in_trap = place.in_trap;
        self.err_trap_skip_stage = place.err_trap_skip_stage;
        self.errexit_fired = place.errexit_fired;
        self.assign_error_abort = place.assign_error_abort;
        self.temp_path = place.temp_path;
        self.merge_stderr = place.merge_stderr;
        self.output_routed = place.output_routed;
        self.nofork = place.nofork;
        self.nofork_now = place.nofork_now;
        self.subst_stderr_held.truncate(place.held_stderr);
        self.own_stderr = place.own_stderr;
        self.deferred_proc_subs.truncate(place.proc_subs);
        self.current_line = place.current_line;
        self.reentry_depth = place.reentry_depth;
        self.operand_tilde = place.operand_tilde;
        self.operand_expand_depth = place.operand_expand_depth;
        self.operand_outer_unquoted = place.operand_outer_unquoted;
        self.operand_replacement = place.operand_replacement;
        self.operand_text = place.operand_text;
        self.operand_in_pattern = place.operand_in_pattern;
        self.pattern_word = place.pattern_word;
        self.fields_for_glob = place.fields_for_glob;
        self.glob_fields_escaped = place.glob_fields_escaped;
        self.decl_operand_fields = place.decl_operand_fields;
        self.expanded_element = place.expanded_element;
    }

    /// Send this shell's output to `pipe` (stdout) and `collected` (stderr),
    /// as a pipeline stage does.
    fn collect_output(&mut self, pipe: &Arc<pipe::Pipe>, collected: &Collected) -> Replaced {
        let callback = self.stderr_sink(collected);
        Replaced {
            callback: self.output_callback.replace(callback),
            pipe_out: self.pipe_out.replace(Arc::clone(pipe)),
            stage_command: self.stream_stdout_command.take(),
            counts: (
                std::mem::take(&mut self.output_emit_count),
                std::mem::take(&mut self.output_stream_stdout_bytes),
                std::mem::take(&mut self.output_stream_stderr_bytes),
            ),
            collects_output: std::mem::replace(&mut self.collects_output, true),
        }
    }

    /// Put a callback in place that calls the current one, and return where
    /// that is kept.
    fn lend_callback(&mut self) -> Option<Arc<StdMutex<Option<OutputCallback>>>> {
        let kept = Arc::new(StdMutex::new(Some(self.output_callback.take()?)));
        let lent = Arc::clone(&kept);
        self.output_callback = Some(Box::new(move |out, err| {
            if let Some(callback) = &mut *lent.lock().unwrap_or_else(|e| e.into_inner()) {
                callback(out, err);
            }
        }));
        Some(kept)
    }

    fn stderr_sink(&self, collected: &Collected) -> OutputCallback {
        let sink = Arc::clone(collected);
        let budget = self.execution_budget.clone();
        Box::new(move |_out, err| {
            let mut sink = sink.lock().unwrap_or_else(|e| e.into_inner());
            // Over the memory limit the command itself fails.
            let _ = sink.stderr.try_append(err, usize::MAX, &budget);
        })
    }
}

fn append(
    collected: &StdMutex<ExecResult>,
    chunk: &[u8],
    budget: &crate::limits::ExecutionBudget,
) -> Result<()> {
    let mut collected = collected.lock().unwrap_or_else(|e| e.into_inner());
    collected
        .stdout
        .try_append(&crate::StreamData::from(chunk), usize::MAX, budget)?;
    Ok(())
}
