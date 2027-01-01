//! Redirection handling (`>`, `>>`, `<`, `<<<`, fd duplication, fd table).
//!
//! Split out of interpreter/mod.rs: input-redirection collection and the
//! output-redirection / fd-routing core. The `FdTarget` enum and
//! `route_fd_table_content` helper stay in the parent module (referenced
//! by interpreter state fields).
//!
//! Redirection failures are reported as `bash: <path>: <reason>` via
//! [`crate::error::io_error_reason`] — never as the `Display` of a
//! [`crate::Error`],
//! whose `io error: ` prefix is a Rust enum shape no shell ever prints.
//!
//! The reason text matters beyond cosmetics: the fuzz/proptest leak detector
//! in `bashkit::testing` suppresses shell echoes of user input only for lines
//! matching a recognized real-shell template. Nightly `glob_fuzz` run 218
//! failed on `</r\0ustc/` — the NUL is dropped during expansion, so the
//! redirect target became `/rustc/` after the target's own input pre-filter
//! had run, and `bash: /rustc/: io error: file not found` was reported as a
//! TM-INF-016 host-path leak instead of an echo.

use super::*;
use crate::error::io_error_reason;

/// The most that bash puts into a pipe for a here-document or here-string.
const HERE_DOC_PIPE_BYTES: usize = 64 * 1024;

/// A redirect target that brace expansion, word splitting or pathname
/// expansion could turn into other than one word (`> $f`, `> out-*`,
/// `> a-{1,2}`), or one with a quoted expansion. Plain words skip the
/// field pass.
fn redirect_target_may_split(redirect: &Redirect) -> bool {
    if !matches!(
        redirect.kind,
        RedirectKind::Output
            | RedirectKind::Clobber
            | RedirectKind::Append
            | RedirectKind::OutputBoth
            | RedirectKind::Input
            | RedirectKind::ReadWrite
            | RedirectKind::DupOutput
            | RedirectKind::DupInput
    ) || redirect.fd_var.is_some()
    {
        return false;
    }
    let word = &redirect.target;
    if word.quoted && !word.has_unquoted_glob {
        // Quoted expansions resolve up front too: `"$@"` may still give
        // several words (ambiguous), and a compound's or function's target
        // expands before its body runs (`f() {..} >"f$((i++))"`).
        return word
            .parts
            .iter()
            .any(|p| !matches!(p, WordPart::Literal(_)));
    }
    word.parts.iter().any(|part| match part {
        WordPart::Literal(text) => text.contains(['*', '?', '[', '{', '(', '\\']),
        _ => true,
    })
}

/// Result of input-redirection processing. `stdin` holds the live-bytes lease
/// of its buffers, so what gives up the one gives back the other (#3257).
pub(crate) struct StdinSetup {
    pub stdin: Option<crate::StreamData>,
    /// Stdin is a `< DEVICE` redirect of an endless device read in full
    /// (bounded buffer): a streaming reader may take it as a live stream
    /// instead (#3159).
    pub endless: Option<crate::fs::EndlessDevice>,
    /// Stdin is this open fd (`<&3`), shared with the commands it runs
    /// (`InputUse::share`).
    pub(super) shared: Option<coproc::InputFd>,
}

/// `redirects` without those that set stdin.
pub(super) fn without_stdin(redirects: &[Redirect]) -> Vec<Redirect> {
    redirects
        .iter()
        .filter(|r| r.fd.unwrap_or(0) != 0 || r.fd_var.is_some() || !redirect_reads(r.kind))
        .cloned()
        .collect()
}

/// `N<file`, `N<<EOF`, `N<&M` with N >= 3: a readable fd for the command.
fn opens_input_fd(redirect: &Redirect) -> bool {
    redirect_reads(redirect.kind)
        && redirect.fd_var.is_none()
        && redirect.fd.is_some_and(|fd| fd >= 3)
}

/// A boxed interpreter future (kept off the caller's poll stack).
type BoxedFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>;

/// Readable fds a command's redirects opened, and what they replaced.
pub(super) struct InputFdScope {
    saved: Vec<(i32, Option<coproc::InputFd>)>,
}

/// Whether a simple command's redirects need resolving before it runs:
/// a target that may split, `1<&M`, or (except for `exec`) a readable fd.
pub(super) fn needs_redirect_prep(name: &str, redirects: &[Redirect]) -> bool {
    redirects.iter().any(|r| {
        redirect_target_may_split(r) || output_dup_input(r) || (name != "exec" && opens_input_fd(r))
    })
}

/// `1<&M` / `2<&M`: a dup written with the input arrow on an output fd.
fn output_dup_input(redirect: &Redirect) -> bool {
    redirect.kind == RedirectKind::DupInput
        && redirect.fd_var.is_none()
        && matches!(redirect.fd, Some(1 | 2))
}

impl Interpreter {
    /// Open the readable fds of `redirects` (`3<file`, `8<<EOF`, `4<&3`) for
    /// the command's duration, so whatever it runs reads them with `<&N` or
    /// `read -u N`. Returns the scope to close and the redirects left to
    /// apply, or `None` when there are none.
    pub(super) fn open_input_fds<'a>(
        &'a mut self,
        redirects: &'a [Redirect],
    ) -> BoxedFuture<'a, Option<(InputFdScope, Vec<Redirect>)>> {
        Box::pin(async move {
            if !redirects.iter().any(opens_input_fd) {
                return Ok(None);
            }
            let mut saved: Vec<(i32, Option<coproc::InputFd>)> = Vec::new();
            // Only what the fd was before the command is kept: `3<a 3<b`
            // drops the first file with its lease.
            let mut save = |fd: i32, previous| {
                if saved.iter().all(|(n, _)| *n != fd) {
                    saved.push((fd, previous));
                }
            };
            let mut remaining = Vec::with_capacity(redirects.len());
            for redirect in redirects {
                let Some(fd) = redirect.fd.filter(|_| opens_input_fd(redirect)) else {
                    remaining.push(redirect.clone());
                    continue;
                };
                match self.open_input_fd(fd, redirect).await {
                    Ok(Some(input)) => {
                        save(fd, self.input_fds.insert(fd, input));
                        // `3<>f` is open for writing too.
                        if redirect.kind == RedirectKind::ReadWrite {
                            remaining.push(redirect.clone());
                        }
                    }
                    // `3<&-` closes it; `3<&1` is `3>&1`.
                    Ok(None) => {
                        save(fd, self.input_fds.remove(&fd));
                        remaining.push(Redirect {
                            kind: RedirectKind::DupOutput,
                            ..redirect.clone()
                        });
                    }
                    // A failure closes what this command already opened.
                    Err(e) => {
                        self.close_input_fds(InputFdScope { saved });
                        return Err(e);
                    }
                }
            }
            Ok(Some((InputFdScope { saved }, remaining)))
        })
    }

    /// Open `redirect` for reading as fd `fd` (>= 3). `None`: it does not
    /// name something to read (`3<&-`, `3<&1`).
    async fn open_input_fd(
        &mut self,
        fd: i32,
        redirect: &Redirect,
    ) -> Result<Option<coproc::InputFd>> {
        self.ensure_persistent_fd_capacity(fd)?;
        if redirect.kind == RedirectKind::DupInput {
            let target = self.expand_redirect_word(&redirect.target).await?;
            return Ok(target.parse().ok().and_then(|m| self.input_fd(m)));
        }
        // The script's own text is already counted as input; only its live
        // copy is charged here.
        if matches!(
            redirect.kind,
            RedirectKind::HereDoc | RedirectKind::HereDocStrip | RedirectKind::HereString
        ) {
            let here_string = redirect.kind == RedirectKind::HereString;
            let mut text = if here_string {
                self.expand_redirect_word(&redirect.target).await?
            } else {
                self.expand_redirect_text(&redirect.target).await?
            };
            if here_string {
                text.push('\n');
            }
            let budget = &self.execution_budget;
            let text = crate::limits::BudgetedString::try_from_string(text, Some(budget))?;
            let (stream, [bytes, text]) =
                crate::StreamData::from_budgeted_string(text, Some(budget))?;
            return Ok(Some(coproc::InputFd::new(
                stream.with_storage([bytes, text]),
            )));
        }
        let as_stdin = Redirect {
            fd: None,
            ..redirect.clone()
        };
        let setup = self
            .process_input_redirections(
                None,
                std::slice::from_ref(&as_stdin),
                InputUse {
                    parts: InParts::Shared,
                    ..InputUse::of(StdinDemand::Nothing)
                },
            )
            .await?;
        if let Some(fd) = setup.shared {
            return Ok(Some(fd));
        }
        Ok(Some(match setup.stdin {
            Some(data) => coproc::InputFd::new(data),
            // `3</dev/stdin`.
            None => coproc::InputFd::sharing(self.stdin.clone()),
        }))
    }

    /// Fd `m` open for reading; 0 is the shell's stdin.
    fn input_fd(&self, m: i32) -> Option<coproc::InputFd> {
        match m {
            0 => Some(coproc::InputFd::sharing(self.stdin.clone())),
            _ => self.input_fds.get(&m).cloned(),
        }
    }

    /// Close the fds `open_input_fds` opened, restoring what they shadowed.
    pub(super) fn close_input_fds(&mut self, scope: InputFdScope) {
        for (fd, previous) in scope.saved.into_iter().rev() {
            match previous {
                Some(buf) => {
                    self.input_fds.insert(fd, buf);
                }
                None => {
                    self.input_fds.remove(&fd);
                }
            }
        }
    }

    /// bash expands a redirect target like a command word (braces, splitting,
    /// globbing) and needs exactly one word back: none or several is an
    /// "ambiguous redirect", an unmatched glob under `failglob` is "no match".
    /// Either way the command does not run (`Err` carries its result).
    /// Targets that may split are expanded here once and replaced by the
    /// resulting literal, so later stages do not expand them again.
    pub(super) fn resolve_split_redirect_targets<'a>(
        &'a mut self,
        redirects: &'a [Redirect],
    ) -> BoxedFuture<'a, std::result::Result<Option<Vec<Redirect>>, ExecResult>> {
        Box::pin(async move {
            if !redirects
                .iter()
                .any(|r| redirect_target_may_split(r) || output_dup_input(r))
            {
                return Ok(Ok(None));
            }
            let mut resolved = redirects.to_vec();
            for redirect in resolved.iter_mut() {
                // `1<&2` duplicates like `1>&2` (bash's dup2 does not care
                // about the arrow on an output fd).
                if output_dup_input(redirect) {
                    redirect.kind = RedirectKind::DupOutput;
                }
                if !redirect_target_may_split(redirect) {
                    continue;
                }
                let word = redirect.target.clone();
                let mut words = Vec::new();
                let braced = self.brace_expand_word(&word);
                for part in braced.as_deref().unwrap_or(std::slice::from_ref(&word)) {
                    let condition = std::mem::take(&mut self.condition_sequence_depth);
                    let fields = self.expand_word_to_glob_fields(part).await;
                    self.condition_sequence_depth = condition;
                    self.finish_expansion()?;
                    let (fields, escaped) = fields?;
                    if part.quoted && !part.has_unquoted_glob {
                        words.extend(fields);
                        continue;
                    }
                    for field in fields {
                        match self.expand_glob_item(&field, escaped).await {
                            Ok(items) => words.extend(items),
                            Err(pat) => {
                                return Ok(Err(ExecResult::err(
                                    self.diag(format!("no match: {pat}\n")),
                                    1,
                                )));
                            }
                        }
                    }
                }
                if words.len() != 1 {
                    let label = redirect_target_label(&word);
                    return Ok(Err(ExecResult::err(
                        self.redirect_error(&label, "ambiguous redirect"),
                        1,
                    )));
                }
                redirect.target = Word::quoted_literal(words.pop().unwrap_or_default());
            }
            Ok(Ok(Some(resolved)))
        })
    }

    /// A target written with a trailing slash names a directory, so an
    /// output redirect to it fails without creating anything. `resolve_path`
    /// drops the slash, so the check has to run on the word as written.
    pub(super) fn rejects_directory_target(&self, target: &str, result: &mut ExecResult) -> bool {
        if !target.ends_with('/') {
            return false;
        }
        result.stdout = crate::StreamData::new();
        result.stderr = self.redirect_error(target, "Is a directory").into();
        result.exit_code = 1;
        true
    }

    /// `$0: line N: PATH: reason` — the shape bash uses for a redirection
    /// that could not be opened.
    pub(super) fn redirect_error(&self, path: &str, reason: &str) -> String {
        self.diag(format!("{path}: {reason}\n"))
    }

    /// `< DEVICE` for a command that says how much stdin it reads
    /// (`head -c N`, `head -n N`, `read`): that much of an endless device,
    /// not its bounded whole-file buffer. `None` for anything else.
    async fn endless_device_input(
        &self,
        target: &str,
        high_fd: Option<i32>,
        demand: StdinDemand,
    ) -> Option<Result<crate::StreamData>> {
        if high_fd.is_some() || !matches!(demand, StdinDemand::Bytes(_) | StdinDemand::Lines(_)) {
            return None;
        }
        let device = crate::fs::EndlessDevice::open(&*self.fs, &self.cwd, target).await?;
        let read = match demand {
            StdinDemand::Bytes(n) if n <= crate::fs::DEVICE_READ_MAX => device.read(n).map(Some),
            StdinDemand::Bytes(_) => Ok(None),
            StdinDemand::Lines(n) => device.read_lines(n),
            _ => return None,
        };
        let bytes = match read {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return Some(Err(crate::error::Error::CommandFailure(
                    self.diag(
                        crate::fs::EndlessDevice::limit_message("", target)
                            .trim_start_matches(": ")
                            .to_string(),
                    ),
                )));
            }
            Err(e) => return Some(Err(e.into())),
        };
        let budget = &self.execution_budget;
        Some((|| {
            budget.consume_input(bytes.len())?;
            budget.consume_work(1 + bytes.len().div_ceil(1024) as u64)?;
            let raw = budget.lease_bytes(bytes.len())?;
            let (stream, text) = crate::StreamData::from_admitted_bytes(bytes, budget)?;
            Ok(stream.with_storage([Some(raw), text]))
        })())
    }

    /// Open the target of `< path` to be read in parts. `None`: read it whole
    /// (`read_input_stream`), which also reports what is wrong with it.
    async fn open_input_parts(
        &self,
        path: &Path,
        parts: InParts,
    ) -> Result<Option<super::stdin::ShellStdin>> {
        if parts == InParts::No || self.proc_subs.input_len(path).is_some() {
            return Ok(None);
        }
        let budget = &self.execution_budget;
        let Some(file) = crate::fs::FileParts::open(&*self.fs, path, Some(budget)).await? else {
            return Ok(None);
        };
        let shared = parts == InParts::Shared;
        let max = self.fs.limits().max_file_size;
        super::stdin::ShellStdin::of_file(file, shared, max, budget).map(Some)
    }

    /// Admit a backend read before loading and retain its capacity through decoding.
    // THREAT[TM-DOS-103]: metadata and device ceilings precede VFS allocation.
    async fn read_input_stream(&self, path: &Path, create: bool) -> Result<crate::StreamData> {
        let budget = &self.execution_budget;
        // `<(cmd)`: share the substitution's buffer, which holds its own
        // lease, rather than copy it (#3164).
        if let Some(stream) = self.proc_subs.input_stream(path) {
            budget.consume_input(stream.len())?;
            return Ok(stream);
        }
        // Open substitution links describe a pipe, not a VFS symlink target.
        // Its owner supplies the buffered size before read_file copies it.
        let buffered = self.proc_subs.input_len(path);
        let source = if buffered.is_some() {
            path.to_path_buf()
        } else {
            match budget.run(crate::fs::canonicalize(&*self.fs, path)).await? {
                Ok(source) => source,
                Err(crate::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                    // Mounted backends can serve a path without synthetic
                    // parent entries. Its stat/read below decide existence.
                    path.to_path_buf()
                }
                Err(error) => return Err(error),
            }
        };
        // Preserve the configured VFS's following policy for actual I/O;
        // canonical resolution above only identifies bounded device reads.
        let size = match budget.run(self.fs.stat(path)).await? {
            Ok(metadata) => metadata.size,
            Err(crate::Error::Io(error))
                if create && error.kind() == std::io::ErrorKind::NotFound =>
            {
                0
            }
            Err(error) => return Err(error),
        };
        let reported = usize::try_from(size)
            .map_err(|_| LimitExceeded::Memory("input redirection size overflow".into()))?;
        let device = match source.to_str() {
            // InMemoryFs devices report zero size but materialize these bounded reads.
            Some("/dev/zero") => 1 << 20,
            Some("/dev/random" | "/dev/urandom") => 8192,
            _ => 0,
        };
        let size = reported.max(device).max(buffered.unwrap_or(0));
        budget.consume_input(size)?;
        budget.consume_work(1 + size.div_ceil(1024) as u64)?;
        let mut raw = budget.lease_bytes(size)?;
        if create {
            // An empty append may load an existing lazy file, so admission
            // must precede opening as well as the subsequent read.
            budget.run(self.fs.append_file(path, b"")).await??;
        }
        let bytes = budget.run(self.fs.read_file(path)).await??;
        budget.consume_input(bytes.len().saturating_sub(size))?;
        raw.merge(budget.lease_bytes(bytes.capacity().saturating_sub(size))?);
        let (stream, text) = crate::StreamData::from_admitted_bytes(bytes, budget)?;
        let stream = stream.with_storage([Some(raw), text]);
        Ok(if buffered.is_some() {
            stream
        } else {
            stream.marked_seekable()
        })
    }

    fn input_stream_from_text(
        &self,
        mut content: String,
        newline: bool,
    ) -> Result<crate::StreamData> {
        let budget = &self.execution_budget;
        // Expansion grew the text by doubling; charge the text, not the slack.
        if content.capacity() / 2 >= content.len() / 2 + 512 {
            content.shrink_to_fit();
        }
        let mut text = crate::limits::BudgetedString::try_from_string(content, Some(budget))?;
        if newline {
            text.try_push_last('\n')?;
        }
        budget.consume_input(
            text.len()
                .checked_mul(2)
                .ok_or_else(|| LimitExceeded::Memory("input redirection size overflow".into()))?,
        )?;
        // bash writes a here-document into a pipe if it fits, else into a file.
        let fits_pipe = text.len() <= HERE_DOC_PIPE_BYTES;
        let (stream, storage) = crate::StreamData::from_budgeted_string(text, Some(budget))?;
        let stream = stream.with_storage(storage);
        Ok(if fits_pipe {
            stream
        } else {
            stream.marked_seekable()
        })
    }

    /// Expand a redirect's target word.
    ///
    /// Important decision (#3268): bash expands redirects apart from the
    /// command's words. A substitution in one keeps its own `set -e` even
    /// under `if` or `||`, and an unset name (`set -u`), a bad substitution
    /// or an arithmetic error ends the shell that expands it. For a program
    /// or a `( )` that is the child bash forks: see `contain_child_error`.
    pub(super) fn expand_redirect_word<'a>(
        &'a mut self,
        word: &'a Word,
    ) -> BoxedFuture<'a, String> {
        Box::pin(async move {
            let condition = std::mem::take(&mut self.condition_sequence_depth);
            let text = self.expand_word(word).await;
            self.condition_sequence_depth = condition;
            self.finish_expansion()?;
            text
        })
    }

    /// [`Self::expand_redirect_word`] for the body of a here-document.
    fn expand_redirect_text<'a>(&'a mut self, body: &'a Word) -> BoxedFuture<'a, String> {
        Box::pin(async move {
            let condition = std::mem::take(&mut self.condition_sequence_depth);
            let text = self.expand_here_doc(body).await;
            self.condition_sequence_depth = condition;
            self.finish_expansion()?;
            text
        })
    }

    /// Process input redirections (< file, <<< string). `input` is how the
    /// command uses an open fd it takes as its stdin.
    pub(super) async fn process_input_redirections(
        &mut self,
        existing_stdin: Option<crate::StreamData>,
        redirects: &[Redirect],
        input: InputUse<'_>,
    ) -> crate::error::Result<StdinSetup> {
        let demand = input.demand;
        let mut stdin = existing_stdin;
        let mut shared = None;

        // The redirect that last sets stdin, and the endless device it named.
        let last_stdin = redirects.iter().rposition(|r| {
            r.fd.unwrap_or(0) == 0
                && matches!(
                    r.kind,
                    RedirectKind::Input
                        | RedirectKind::ReadWrite
                        | RedirectKind::HereString
                        | RedirectKind::HereDoc
                        | RedirectKind::HereDocStrip
                        | RedirectKind::DupInput
                )
        });
        let mut endless = None;
        for (index, redirect) in redirects.iter().enumerate() {
            // Fd N >= 1 for an input-side redirect (`3<f`, `4<<<w`, `5<>f`):
            // only opened here, to report what cannot be. Where a command
            // reads it, `open_input_fds` has taken it.
            let high_fd = redirect.fd.filter(|&fd| fd != 0);
            match redirect.kind {
                RedirectKind::ReadWrite => {
                    // `<>`: open (creating) the file read-write.
                    let target_path = self.expand_redirect_word(&redirect.target).await?;
                    let path = self.resolve_path(&target_path);
                    let content = if is_dev_null(&path) {
                        crate::StreamData::new()
                    } else if !self.shell_features.has_file_redirects() {
                        return Err(crate::error::Error::Execution(
                            self.diag(format!("{}: filesystem redirection disabled", target_path)),
                        ));
                    } else {
                        // Keep backend-admission state off recursive command frames.
                        let opened = Box::pin(self.read_input_stream(&path, true)).await;
                        match opened {
                            Ok(content) => content,
                            Err(e @ (crate::Error::ResourceLimit(_) | crate::Error::Cancelled)) => {
                                return Err(e);
                            }
                            Err(e) => {
                                return Err(crate::error::Error::CommandFailure(
                                    self.diag(format!("{target_path}: {}\n", io_error_reason(&e))),
                                ));
                            }
                        }
                    };
                    if high_fd.is_none() {
                        stdin = Some(content);
                    }
                }
                RedirectKind::Input => {
                    if !self.shell_features.has_file_redirects()
                        && !word_is_literal_dev_null(&redirect.target)
                    {
                        return Err(crate::error::Error::Execution(self.diag(format!(
                            "{}: filesystem redirection disabled",
                            redirect_target_label(&redirect.target)
                        ))));
                    }
                    let target_path = self.expand_redirect_word(&redirect.target).await?;
                    let path = self.resolve_path(&target_path);
                    // Handle /dev/null at interpreter level - cannot be bypassed
                    if self.fd_alias(&path) == Some(0) {
                        // `< /dev/stdin` re-reads the current stdin: no-op.
                    } else if let Some(fd) =
                        self.fd_alias(&path).and_then(|n| self.input_fds.get(&n))
                    {
                        let fd = fd.clone();
                        stdin =
                            Box::pin(self.take_input(&fd.source, demand, input.read_args)).await?;
                    } else if is_dev_null(&path) {
                        stdin = Some(crate::StreamData::new()); // EOF
                    } else if !self.shell_features.has_file_redirects() {
                        return Err(crate::error::Error::Execution(
                            self.diag(format!("{}: filesystem redirection disabled", target_path)),
                        ));
                    } else if let Some(endless) =
                        Box::pin(self.endless_device_input(&target_path, high_fd, demand)).await
                    {
                        // `head -c N < /dev/zero`: exactly what is asked (#3159).
                        let content = endless?;
                        stdin = Some(content);
                    } else if let Some(source) =
                        Box::pin(self.open_input_parts(&path, input.parts)).await?
                    {
                        if high_fd.is_none() {
                            shared = Some((index, coproc::InputFd::sharing(source)));
                        }
                    } else {
                        // Lexical check only: no extra VFS round trip for
                        // ordinary files.
                        if demand == StdinDemand::All
                            && high_fd.is_none()
                            && last_stdin == Some(index)
                            && path.starts_with("/dev")
                        {
                            endless =
                                crate::fs::EndlessDevice::open(&*self.fs, &self.cwd, &target_path)
                                    .await;
                        }
                        match Box::pin(self.read_input_stream(&path, false)).await {
                            Ok(content) => {
                                if high_fd.is_none() {
                                    stdin = Some(content);
                                }
                            }
                            Err(e @ (crate::Error::ResourceLimit(_) | crate::Error::Cancelled)) => {
                                return Err(e);
                            }
                            Err(e) => {
                                return Err(crate::error::Error::CommandFailure(
                                    self.redirect_error(&target_path, &io_error_reason(&e)),
                                ));
                            }
                        }
                    }
                }
                RedirectKind::HereString => {
                    // <<< string - use the target as stdin content
                    let content = self.expand_redirect_word(&redirect.target).await?;
                    let content = self.input_stream_from_text(content, true)?;
                    if high_fd.is_none() {
                        stdin = Some(content);
                    }
                }
                RedirectKind::HereDoc | RedirectKind::HereDocStrip => {
                    // << EOF / <<- EOF - use the heredoc content as stdin;
                    // `3<<EOF` feeds fd 3.
                    let content = self.expand_redirect_text(&redirect.target).await?;
                    let content = self.input_stream_from_text(content, false)?;
                    if high_fd.is_none() {
                        stdin = Some(content);
                    }
                }
                RedirectKind::DupInput => {
                    let target = self.expand_redirect_word(&redirect.target).await?;
                    if target == "-" && high_fd.is_none() {
                        stdin = Some(crate::StreamData::closed_stdin());
                        continue;
                    }
                    if target.is_empty() && high_fd.is_none() {
                        // `<&${C[0]}` after the coproc was reaped: an error,
                        // not a read of the shell's stdin.
                        // WTF: quoted (`<&"${C[0]}"`) bash says `Bad file
                        // descriptor` and names the word with its quotes;
                        // the AST does not keep that quoting here.
                        return Err(crate::error::Error::CommandFailure(self.redirect_error(
                            &redirect_target_label(&redirect.target),
                            "ambiguous redirect",
                        )));
                    }
                    let Ok(src) = target.parse::<i32>() else {
                        continue;
                    };
                    if high_fd.is_some() || src == 0 {
                        continue;
                    }
                    // `<&3` on a readable fd: that fd for the commands it
                    // runs, or what this one reads of it.
                    match self.input_fds.get(&src).cloned() {
                        Some(fd) if input.share => shared = Some((index, fd)),
                        Some(fd) => {
                            let mut content =
                                Box::pin(self.take_input(&fd.source, demand, input.read_args))
                                    .await?;
                            if let Some(content) = &mut content {
                                content.admit_storage(&self.execution_budget)?;
                            }
                            stdin = content;
                        }
                        // `<&5` with fd 5 never opened (or closed): bash
                        // reports it and does not run the command.
                        None if src >= 3 && !self.exec_fd_table.contains_key(&src) => {
                            return Err(crate::error::Error::CommandFailure(
                                self.redirect_error(&target, "Bad file descriptor"),
                            ));
                        }
                        None => {}
                    }
                }
                _ => {
                    // Output redirections handled separately
                }
            }
        }

        Ok(StdinSetup {
            stdin,
            endless,
            // Unless a later redirect set stdin (`<&3 <f`).
            shared: shared.and_then(|(at, fd)| (last_stdin == Some(at)).then_some(fd)),
        })
    }

    /// `set -C`: `&>file` (like `>file`) may not truncate an existing file.
    pub(super) async fn clobber_refused(&self, path: &Path) -> bool {
        self.scoped.variables.get("SHOPT_C").map(String::as_str) == Some("1")
            && self.fs.stat(path).await.is_ok_and(clobber_protected)
    }

    pub(super) fn disabled_redirect_error(&self, redirects: &[Redirect]) -> Option<String> {
        for redirect in redirects {
            if !self.shell_features.has_process_substitution()
                && word_has_process_substitution(&redirect.target)
            {
                return Some(self.diag("process substitution disabled\n"));
            }

            if !self.shell_features.has_file_redirects()
                && matches!(
                    redirect.kind,
                    RedirectKind::Output
                        | RedirectKind::Clobber
                        | RedirectKind::Append
                        | RedirectKind::Input
                        | RedirectKind::ReadWrite
                        | RedirectKind::OutputBoth
                )
                && !word_is_literal_dev_null(&redirect.target)
            {
                return Some(self.diag(format!(
                    "{}: filesystem redirection disabled\n",
                    redirect_target_label(&redirect.target)
                )));
            }
        }
        None
    }
}

/// Whether `redirects` leave fd 1 and fd 2 writing to the same place
/// (`2>&1`, `>f 2>&1`, `&>f`, `>&f`), worked out in order on the words as
/// written. `None` when none of them touches fd 1 or 2 (the caller's state
/// stands); a target only known after expansion (`>&$fd`) counts as apart.
pub(super) fn stdout_stderr_joined(redirects: &[Redirect]) -> Option<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum Dest {
        Fd(i32),
        Opened(usize),
        Unknown,
    }
    let mut fds = [Dest::Fd(1), Dest::Fd(2)];
    let mut touched = false;
    for (i, r) in redirects.iter().enumerate() {
        if r.fd_var.is_some() {
            continue;
        }
        let literal = match r.target.parts.as_slice() {
            [WordPart::Literal(t)] => Some(t.as_str()),
            _ => None,
        };
        let (fd, dest) = match r.kind {
            RedirectKind::Output | RedirectKind::Clobber | RedirectKind::Append => {
                (r.fd.unwrap_or(1), Dest::Opened(i))
            }
            RedirectKind::ReadWrite => (r.fd.unwrap_or(0), Dest::Opened(i)),
            RedirectKind::OutputBoth => {
                fds = [Dest::Opened(i); 2];
                touched = true;
                continue;
            }
            RedirectKind::DupOutput | RedirectKind::DupInput => {
                let default = if r.kind == RedirectKind::DupOutput {
                    1
                } else {
                    0
                };
                let fd = r.fd.unwrap_or(default);
                let dest = match literal.map(DupTarget::parse) {
                    Some(DupTarget::Fd(n @ (1 | 2))) => fds[(n - 1) as usize],
                    Some(DupTarget::Fd(n)) => Dest::Fd(n),
                    Some(DupTarget::File) if fd == 1 && r.kind == RedirectKind::DupOutput => {
                        fds = [Dest::Opened(i); 2];
                        touched = true;
                        continue;
                    }
                    _ => Dest::Unknown,
                };
                (fd, dest)
            }
            _ => continue,
        };
        if let 1 | 2 = fd {
            fds[(fd - 1) as usize] = dest;
            touched = true;
        }
    }
    touched.then(|| fds[0] == fds[1] && fds[0] != Dest::Unknown)
}

// ---------------------------------------------------------------------------
// Persistent descriptors: `exec` redirections and `{var}` named fds.
//
// Important decisions:
// - The shell's descriptors are virtual, per interpreter (tenant isolation):
//   output fds live in `exec_fd_table`, readable fds in `input_fds`
//   (`coproc.rs`: open file descriptions that copies and subshells share).
//   No host fd is ever touched.
// - `{var}>file` allocates the lowest free fd >= 10 (bash's
//   `fcntl(F_DUPFD, 10)`) and stores it in `var`. bash never undoes a
//   `{var}` redirection, so on any command (not just `exec`) the fd stays
//   open: it is applied here persistently and removed from the command's own
//   redirect list.
// - `>&N` / `<&N` with N closed is `bash: N: Bad file descriptor` (status 1).
// - `N<>file` reads the file and appends writes to it. WTF: the shared
//   read/write offset is not modelled; bash writes at the current offset
//   (overwriting from the start of an existing file).
// ---------------------------------------------------------------------------

/// First fd handed out by `{var}` redirections (bash keeps 0-9 for the user).
const NAMED_FD_BASE: i32 = 10;
/// First coproc read fd; coproc pairs are handed out downward from here.
pub(super) const COPROC_FIRST_FD: i32 = 63;

/// What the word of `N>&word` names once expanded.
pub(super) enum DupTarget {
    /// A descriptor number: duplicate it.
    Fd(i32),
    /// `-`: close fd N.
    Close,
    /// Anything else: a file (`>&file` means `&>file`).
    File,
}

impl DupTarget {
    pub(super) fn parse(word: &str) -> Self {
        // `N>&M-` moves M: for one command that is a plain dup of M (the
        // close only lasts as long as the command).
        let word = match word.strip_suffix('-') {
            Some(fd) if !fd.is_empty() => fd,
            _ => word,
        };
        if word == "-" {
            Self::Close
        } else if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) {
            word.parse().map_or(Self::File, Self::Fd)
        } else {
            Self::File
        }
    }
}

fn bad_fd_error(prefix: &str, word: &str) -> ExecResult {
    ExecResult::err(format!("{prefix}{word}: Bad file descriptor\n"), 1)
}

fn ambiguous_redirect_error(prefix: &str, word: &str) -> ExecResult {
    ExecResult::err(format!("{prefix}{word}: ambiguous redirect\n"), 1)
}

/// `set -C`: `>` may not truncate an existing file. A pipe (FIFO, process
/// substitution) is not truncated, so it stays writable.
fn clobber_protected(meta: crate::fs::Metadata) -> bool {
    meta.file_type != crate::fs::FileType::Fifo
}

impl Interpreter {
    /// Descriptor a `/dev/...` redirect target aliases (`dev_fd_alias`),
    /// except an open process substitution's `/dev/fd/N`: that is a pipe
    /// end, opened through the fs like a file (`ProcSubFs`).
    pub(super) fn fd_alias(&self, path: &Path) -> Option<i32> {
        dev_fd_alias(path).filter(|&fd| fd < 3 || !self.proc_subs.is_open(fd))
    }

    /// Whether `fd` is open in this shell.
    pub(super) fn fd_is_open(&self, fd: i32) -> bool {
        if matches!(self.exec_fd_table.get(&fd), Some(FdTarget::Closed)) {
            return false;
        }
        (0..=2).contains(&fd)
            || self.exec_fd_table.contains_key(&fd)
            || self.input_fds.contains_key(&fd)
    }

    fn close_fd(&mut self, fd: i32) {
        self.exec_fd_table.remove(&fd);
        self.input_fds.remove(&fd);
    }

    /// `N>&M` / `N<&M` for N >= 3: N becomes a copy of M.
    fn dup_fd(&mut self, n: i32, m: i32) {
        if n == m {
            return;
        }
        let out = (matches!(m, 1 | 2) || self.exec_fd_table.contains_key(&m))
            .then(|| self.exec_fd_alias_target(m));
        let input = self.input_fd(m);
        self.close_fd(n);
        if let Some(target) = out {
            self.exec_fd_table.insert(n, target);
        }
        if let Some(input) = input {
            self.input_fds.insert(n, input);
        }
    }

    /// Lowest free fd >= 10, as bash allocates for `{var}` redirections.
    fn allocate_named_fd(&self) -> Result<i32> {
        let mut fd = NAMED_FD_BASE;
        while self.fd_is_open(fd) {
            fd += 1;
        }
        self.ensure_persistent_fd_capacity(fd)?;
        Ok(fd)
    }

    /// Apply a command's `{var}` redirections persistently and return the
    /// rest, or the failed redirection's result.
    pub(super) async fn apply_named_fd_redirects(
        &mut self,
        redirects: &[Redirect],
    ) -> Result<std::result::Result<Vec<Redirect>, ExecResult>> {
        let mut remaining = Vec::with_capacity(redirects.len());
        for redirect in redirects {
            if redirect.fd_var.is_some() {
                if let Some(err) = self.apply_persistent_redirect(redirect).await? {
                    return Ok(Err(err));
                }
            } else {
                remaining.push(redirect.clone());
            }
        }
        Ok(Ok(remaining))
    }

    /// Apply one redirection to the shell itself (as `exec` does). Returns
    /// the error result when it fails.
    pub(super) async fn apply_persistent_redirect(
        &mut self,
        redirect: &Redirect,
    ) -> Result<Option<ExecResult>> {
        let Some(var) = redirect.fd_var.as_deref() else {
            return self.open_persistent_fd(redirect, redirect.fd).await;
        };
        let dup;
        let mut redirect = redirect;
        if matches!(
            redirect.kind,
            RedirectKind::DupOutput | RedirectKind::DupInput
        ) {
            let target = self.expand_redirect_word(&redirect.target).await?;
            if target == "-" {
                // `{var}>&-` closes the fd named by `$var`.
                let value = self.expand_name_or_array_element(var);
                if value.is_empty() {
                    return Ok(Some(ambiguous_redirect_error(&self.diag_prefix(), var)));
                }
                if let Ok(fd) = value.trim().parse::<i32>()
                    && fd >= 0
                {
                    self.close_fd(fd);
                }
                return Ok(None);
            }
            if target.parse::<i32>().is_err() {
                return Ok(Some(ambiguous_redirect_error(&self.diag_prefix(), var)));
            }
            dup = Redirect {
                target: Word::quoted_literal(target),
                ..redirect.clone()
            };
            redirect = &dup;
        }
        let fd = self.allocate_named_fd()?;
        if let Some(err) = self.open_persistent_fd(redirect, Some(fd)).await? {
            return Ok(Some(err));
        }
        let base = var.split('[').next().unwrap_or(var);
        let resolved = self.resolve_nameref(base).to_string();
        if self.var_attrs_get(&resolved).contains(VarAttrs::READONLY) {
            self.close_fd(fd);
            self.refuse_readonly(base);
            if self.has_arith_unbound() {
                return Ok(Some(ExecResult::err("", 1)));
            }
            return Ok(Some(ExecResult::err(
                format!(
                    "{p}{base}: readonly variable\n{p}{var}: cannot assign fd to variable\n",
                    p = self.diag_prefix()
                ),
                1,
            )));
        }
        self.set_parameter_expansion_target(var, fd.to_string());
        Ok(None)
    }

    /// Open `redirect` on `fd` (its default fd when `None`) for the rest of
    /// the shell's life.
    async fn open_persistent_fd(
        &mut self,
        redirect: &Redirect,
        fd: Option<i32>,
    ) -> Result<Option<ExecResult>> {
        // `exec 0<f` is `exec <f`.
        let fd = fd.filter(|&n| n != 0 || !redirect_reads(redirect.kind));
        match redirect.kind {
            RedirectKind::Input | RedirectKind::ReadWrite => {
                let target_path = self.expand_redirect_word(&redirect.target).await?;
                if target_path.is_empty() {
                    return Ok(Some(ExecResult::err(
                        self.diag(": No such file or directory\n"),
                        1,
                    )));
                }
                let path = self.resolve_path(&target_path);
                let read_write = redirect.kind == RedirectKind::ReadWrite;
                // `exec < /dev/fd/N` is `exec <&N`.
                if !read_write && let Some(open) = self.fd_alias(&path) {
                    if fd.unwrap_or(0) == open {
                        return Ok(None);
                    }
                    if self.input_fd(open).is_some() {
                        let dup = Redirect {
                            kind: RedirectKind::DupInput,
                            target: Word::quoted_literal(open.to_string()),
                            ..redirect.clone()
                        };
                        return Box::pin(self.open_persistent_fd(&dup, fd)).await;
                    }
                }
                if is_dev_null(&path) {
                    match fd {
                        Some(n) => {
                            self.ensure_persistent_fd_capacity(n)?;
                            self.close_fd(n);
                            self.input_fds
                                .insert(n, coproc::InputFd::new(Default::default()));
                            if read_write {
                                self.exec_fd_table.insert(n, FdTarget::DevNull);
                            }
                        }
                        None => self.replace_shell_stdin(crate::StreamData::new()),
                    }
                    return Ok(None);
                }
                if !self.shell_features.has_file_redirects() {
                    return Err(crate::error::Error::Execution(
                        self.diag(format!("{target_path}: filesystem redirection disabled")),
                    ));
                }
                if read_write && let Err(e) = self.fs.append_file(&path, b"").await {
                    return Ok(Some(ExecResult::err(
                        self.diag(format!("{target_path}: {}\n", io_error_reason(&e))),
                        1,
                    )));
                }
                if !read_write
                    && let Some(source) =
                        Box::pin(self.open_input_parts(&path, InParts::Shared)).await?
                {
                    match fd {
                        Some(n) => {
                            self.ensure_persistent_fd_capacity(n)?;
                            self.close_fd(n);
                            self.input_fds.insert(n, coproc::InputFd::sharing(source));
                        }
                        None => self.stdin = source,
                    }
                    return Ok(None);
                }
                let content = match Box::pin(self.read_input_stream(&path, false)).await {
                    Ok(c) => c,
                    Err(e @ (crate::Error::ResourceLimit(_) | crate::Error::Cancelled)) => {
                        return Err(e);
                    }
                    Err(e) => {
                        return Ok(Some(ExecResult::err(
                            self.diag(format!("{target_path}: {}\n", io_error_reason(&e))),
                            1,
                        )));
                    }
                };
                match fd {
                    Some(n) => {
                        self.ensure_persistent_fd_capacity(n)?;
                        self.close_fd(n);
                        self.input_fds.insert(n, coproc::InputFd::new(content));
                        if read_write {
                            let file = self.read_write_file(n, path, target_path);
                            self.exec_fd_table.insert(n, FdTarget::File(file));
                        }
                    }
                    // exec < file: redirect stdin for subsequent commands
                    None => {
                        self.replace_shell_stdin(content);
                    }
                }
            }
            RedirectKind::HereString | RedirectKind::HereDoc | RedirectKind::HereDocStrip => {
                let newline = redirect.kind == RedirectKind::HereString;
                let content = if newline {
                    self.expand_redirect_word(&redirect.target).await?
                } else {
                    self.expand_redirect_text(&redirect.target).await?
                };
                let content = self.input_stream_from_text(content, newline)?;
                match fd {
                    Some(n) => {
                        self.ensure_persistent_fd_capacity(n)?;
                        self.close_fd(n);
                        self.input_fds.insert(n, coproc::InputFd::new(content));
                    }
                    None => {
                        self.replace_shell_stdin(content);
                    }
                }
            }
            RedirectKind::DupInput | RedirectKind::DupOutput => {
                let mut target = self.expand_redirect_word(&redirect.target).await?;
                // `exec N>&M-` moves fd M to N: dup, then close M.
                let moved = target.len() > 1
                    && target.ends_with('-')
                    && target[..target.len() - 1]
                        .bytes()
                        .all(|b| b.is_ascii_digit());
                if moved {
                    target.pop();
                }
                let default_fd = i32::from(redirect.kind == RedirectKind::DupOutput);
                let n = fd.unwrap_or(default_fd);
                if target == "-" || target == "&-" {
                    // `N>&-` and `N<&-` both close fd N. For 1 and 2 the
                    // entry stays so a later write reports a closed
                    // descriptor instead of reaching the caller.
                    if n == 0 {
                        self.replace_shell_stdin(crate::StreamData::closed_stdin());
                    } else if matches!(n, 1 | 2) {
                        self.ensure_persistent_fd_capacity(n)?;
                        self.exec_fd_table.insert(n, FdTarget::Closed);
                    } else if n >= 3 {
                        self.close_fd(n);
                    }
                    return Ok(None);
                }
                let Ok(m) = target.parse::<i32>() else {
                    if redirect.kind == RedirectKind::DupInput || n != 1 {
                        return Ok(Some(ambiguous_redirect_error(&self.diag_prefix(), &target)));
                    }
                    return self.open_persistent_output(1, target, false, true).await;
                };
                if !self.fd_is_open(m) {
                    return Ok(Some(bad_fd_error(&self.diag_prefix(), &target)));
                }
                match n {
                    0 => {
                        // `exec <&N`: stdin is what is left of fd N.
                        if let Some(input) = self.input_fd(m) {
                            self.stdin = input.source;
                        }
                    }
                    1 | 2 => {
                        // `exec N>&M` duplicates fd M to fd N
                        let target_entry = self.exec_fd_alias_target(m);
                        self.exec_fd_table.insert(n, target_entry);
                    }
                    _ => {
                        self.ensure_persistent_fd_capacity(n)?;
                        self.dup_fd(n, m);
                    }
                }
                if moved && m != n {
                    if matches!(m, 1 | 2) {
                        self.exec_fd_table.insert(m, FdTarget::Closed);
                    } else if m >= 3 {
                        self.close_fd(m);
                    }
                }
            }
            RedirectKind::Output
            | RedirectKind::Clobber
            | RedirectKind::Append
            | RedirectKind::OutputBoth => {
                let target = self.expand_redirect_word(&redirect.target).await?;
                return self
                    .open_persistent_output(
                        fd.unwrap_or(1),
                        target,
                        redirect.kind == RedirectKind::Append,
                        redirect.kind == RedirectKind::OutputBoth,
                    )
                    .await;
            }
        }
        Ok(None)
    }

    // Both spellings of &> open once, then duplicate stdout onto stderr.
    // Do not change either descriptor if opening the destination fails.
    async fn open_persistent_output(
        &mut self,
        n: i32,
        target_path: String,
        append: bool,
        both: bool,
    ) -> Result<Option<ExecResult>> {
        let path = self.resolve_path(&target_path);
        self.ensure_persistent_fd_capacity(n)?;
        let entry = if let Some(target_fd) = self.fd_alias(&path) {
            self.exec_fd_alias_target(target_fd)
        } else if is_dev_null(&path) {
            FdTarget::DevNull
        } else if let Some(substitution) =
            crate::fs::proc_sub_fd(&path).and_then(|fd| self.take_deferred_proc_sub(fd))
        {
            // `exec 3> >(cmd)`: `cmd` reads fd 3 as it is written.
            match self.start_output_substitution(substitution).await {
                Ok(writer) => FdTarget::Coproc(writer),
                Err(stderr) => return Ok(Some(ExecResult::err(stderr, 1))),
            }
        } else {
            // Truncate (or create) the file on open, like real
            // `exec >file`; a failed open leaves the fd as it was.
            let opened = if append {
                self.fs.append_file(&path, b"").await
            } else {
                self.fs.write_file(&path, b"").await
            };
            if let Err(e) = opened {
                return Ok(Some(ExecResult::err(
                    self.diag(format!("{target_path}: {}\n", io_error_reason(&e))),
                    1,
                )));
            }
            FdTarget::File(open_file::OpenFile::new(path, target_path, append))
        };
        if n >= 3 {
            self.close_fd(n);
        }
        if both {
            self.exec_fd_table.insert(2, entry.clone());
        }
        self.exec_fd_table.insert(n, entry);
        Ok(None)
    }
}

/// Whether the redirection is one of the command's stdin.
pub(super) fn reads_stdin(redirect: &Redirect) -> bool {
    redirect.fd.unwrap_or(0) == 0 && redirect_reads(redirect.kind)
}

/// Whether the redirection's default fd is 0.
fn redirect_reads(kind: RedirectKind) -> bool {
    !matches!(
        kind,
        RedirectKind::Output
            | RedirectKind::Clobber
            | RedirectKind::Append
            | RedirectKind::DupOutput
            | RedirectKind::OutputBoth
    )
}

impl Interpreter {
    /// Resolve and open a live command's output fds before invoking host code.
    /// Duplication copies the current destination, preserving redirect order.
    pub(super) async fn live_command_routes(
        &mut self,
        redirects: &[Redirect],
        fs: Arc<dyn FileSystem>,
    ) -> Result<[crate::command::CommandRoute; 2]> {
        use crate::command::CommandRoute as Route;
        let mut fds = HashMap::from([(1, Route::Stdout), (2, Route::Stderr)]);
        for (fd, target) in &self.exec_fd_table {
            // Past the scopes that have ended: a job may outlive the group
            // whose descriptors it writes to.
            let route = match (self.returned_stream(target), output::live_target(target)) {
                (Some(output::Stream::Out), _) => Route::Stdout,
                (Some(output::Stream::Err), _) => Route::Stderr,
                (None, Some(FdTarget::File(file))) => {
                    Route::file(fs.clone(), file, &self.execution_budget)?
                }
                (None, Some(FdTarget::DevNull) | None) => Route::Discard,
                (None, Some(FdTarget::Closed)) => Route::Closed,
                (None, Some(FdTarget::Coproc(writer))) => Route::Pipe(writer.pipe().clone()),
                (None, Some(FdTarget::Substitution(sink))) => sink
                    .pipe()
                    .map_or(Route::Discard, |pipe| Route::Pipe(Arc::clone(pipe))),
                (None, Some(FdTarget::Scope(scope, stream))) => Route::Scope(scope, stream),
            };
            fds.insert(*fd, route);
        }
        for redirect in redirects {
            // `1<>f` is an output too; `<>f` is not.
            let read_write =
                redirect.kind == RedirectKind::ReadWrite && redirect.fd.unwrap_or(0) != 0;
            if !matches!(
                redirect.kind,
                RedirectKind::Output
                    | RedirectKind::Clobber
                    | RedirectKind::Append
                    | RedirectKind::OutputBoth
                    | RedirectKind::DupOutput
            ) && !read_write
            {
                continue;
            }
            let source = redirect.fd.unwrap_or(1);
            let target = self.expand_redirect_word(&redirect.target).await?;
            let route = if redirect.kind == RedirectKind::DupOutput {
                if target == "-" {
                    Route::Closed
                } else {
                    let fd = target.parse::<i32>().map_err(|_| {
                        crate::Error::CommandFailure(
                            self.redirect_error(&target, "Bad file descriptor"),
                        )
                    })?;
                    fds.get(&fd).cloned().ok_or_else(|| {
                        crate::Error::CommandFailure(
                            self.redirect_error(&target, "Bad file descriptor"),
                        )
                    })?
                }
            } else {
                let path = self.resolve_path(&target);
                if let Some(fd) = self.fd_alias(&path) {
                    fds.get(&fd).cloned().ok_or_else(|| {
                        crate::Error::CommandFailure(
                            self.redirect_error(&target, "Bad file descriptor"),
                        )
                    })?
                } else if is_dev_null(&path) {
                    Route::Discard
                } else {
                    if matches!(
                        redirect.kind,
                        RedirectKind::Output | RedirectKind::OutputBoth
                    ) && self
                        .scoped
                        .variables
                        .get("SHOPT_C")
                        .is_some_and(|v| v == "1")
                        && fs.stat(&path).await.is_ok_and(clobber_protected)
                    {
                        return Err(crate::Error::CommandFailure(
                            self.redirect_error(&target, "cannot overwrite existing file"),
                        ));
                    }
                    let open = if read_write || redirect.kind == RedirectKind::Append {
                        fs.append_file(&path, b"").await
                    } else {
                        fs.write_file(&path, b"").await
                    };
                    match open {
                        Ok(()) => {}
                        Err(error @ crate::Error::Io(_)) => {
                            return Err(crate::Error::CommandFailure(
                                self.redirect_error(&target, &io_error_reason(&error)),
                            ));
                        }
                        Err(error) => return Err(error),
                    }
                    let file = if read_write {
                        self.read_write_file(source, path, target)
                    } else {
                        let append = redirect.kind == RedirectKind::Append;
                        open_file::OpenFile::new(path, target, append)
                    };
                    Route::file(fs.clone(), file, &self.execution_budget)?
                }
            };
            if redirect.kind == RedirectKind::OutputBoth {
                fds.insert(1, route.clone());
                fds.insert(2, route);
            } else {
                fds.insert(source, route);
            }
        }
        Ok([
            fds.remove(&1).unwrap_or(Route::Closed),
            fds.remove(&2).unwrap_or(Route::Closed),
        ])
    }
}

#[cfg(test)]
mod input_admission_tests {
    use super::*;

    fn ordinary_input(kind: RedirectKind) -> Redirect {
        Redirect {
            kind,
            fd: None,
            fd_var: None,
            target: Word::quoted_literal("/a"),
            heredoc_delim: None,
        }
    }

    #[tokio::test]
    async fn input_admission_mount_refuses_lazy_before_loading() {
        let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::clone(&loads);
        let mounted = Arc::new(crate::InMemoryFs::new());
        mounted.add_lazy_file(
            "/a",
            2,
            0o644,
            Arc::new(move || {
                observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                b"ab".to_vec()
            }),
        );
        let fs = crate::MountableFs::new(Arc::new(crate::InMemoryFs::new()));
        fs.mount("/mnt/input", mounted).unwrap();
        let mut bash = crate::Bash::builder()
            .fs(Arc::new(fs))
            .limits(crate::ExecutionLimits::new().max_live_intermediate_bytes(1))
            .build();
        bash.interpreter.begin_execution_budget();
        let result = bash
            .interpreter
            .read_input_stream(Path::new("/mnt/input/a"), false)
            .await;
        assert!(matches!(result, Err(crate::Error::ResourceLimit(_))));
        assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
    }

    #[tokio::test]
    async fn input_admission_tiny_buffered_pipe() {
        // `<(cmd)`'s capture holds its own lease; the redirect shares the
        // buffer instead of copying it, so even a 1-byte budget admits it
        // and nothing more is leased (#3164).
        let mut bash = crate::Bash::builder()
            .limits(crate::ExecutionLimits::new().max_live_intermediate_bytes(1))
            .build();
        bash.interpreter.begin_execution_budget();
        bash.interpreter
            .proc_subs
            .open(63, crate::fs::ProcSubData::test_input(b"ab"));
        let path = Path::new("/dev/fd/63");
        assert_eq!(bash.interpreter.fs.stat(path).await.unwrap().size, 0);
        let stream = bash
            .interpreter
            .read_input_stream(path, false)
            .await
            .unwrap();
        assert_eq!(stream.as_bytes(), b"ab");
        assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        let shared = bash.interpreter.proc_subs.input_stream(path).unwrap();
        assert!(
            stream.is_view_of(&shared),
            "the redirect copied the capture"
        );
        drop(stream);
        // A second reader sees the same bytes (the fd stays open).
        let again = bash
            .interpreter
            .read_input_stream(path, false)
            .await
            .unwrap();
        assert_eq!(again.as_bytes(), b"ab");
        assert!(bash.interpreter.proc_subs.is_open(63));
    }

    #[tokio::test]
    async fn input_admission_readwrite_refuses_lazy_load_before_open() {
        let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::clone(&loads);
        let fs = Arc::new(crate::InMemoryFs::new());
        fs.add_lazy_file(
            "/a",
            2,
            0o644,
            Arc::new(move || {
                observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                b"ab".to_vec()
            }),
        );
        let mut bash = crate::Bash::builder()
            .fs(fs)
            .limits(crate::ExecutionLimits::new().max_aggregate_input_bytes(1))
            .build();
        bash.interpreter.begin_execution_budget();
        let redirect = ordinary_input(RedirectKind::ReadWrite);
        let result = bash
            .interpreter
            .process_input_redirections(None, &[redirect], InputUse::of(StdinDemand::All))
            .await;
        assert!(matches!(result, Err(crate::Error::ResourceLimit(_))));
        assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn input_admission_preserves_cancellation_during_tiny_read() {
        for kind in [RedirectKind::Input, RedirectKind::ReadWrite] {
            let fs = Arc::new(crate::InMemoryFs::new());
            let mut bash = crate::Bash::builder().fs(fs.clone()).build();
            bash.interpreter.begin_execution_budget();
            let token = bash.interpreter.cancellation_token();
            fs.add_lazy_file(
                "/a",
                2,
                0o644,
                Arc::new(move || {
                    token.store(true, std::sync::atomic::Ordering::Relaxed);
                    b"ab".to_vec()
                }),
            );
            let redirect = ordinary_input(kind);
            let result = bash
                .interpreter
                .process_input_redirections(None, &[redirect], InputUse::of(StdinDemand::All))
                .await;
            assert!(
                matches!(result, Err(crate::Error::Cancelled)),
                "cancellation must not become a command failure"
            );
            assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        }
    }

    #[tokio::test]
    async fn input_admission_refuses_lazy_read_before_loading() {
        for limits in [
            crate::ExecutionLimits::new().max_aggregate_input_bytes(1),
            crate::ExecutionLimits::new().max_live_intermediate_bytes(1),
        ] {
            let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let observed = Arc::clone(&loads);
            let fs = Arc::new(crate::InMemoryFs::new());
            fs.add_lazy_file(
                "/a",
                2,
                0o644,
                Arc::new(move || {
                    observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    b"ab".to_vec()
                }),
            );
            let mut bash = crate::Bash::builder().fs(fs).limits(limits).build();
            bash.interpreter.begin_execution_budget();
            let result = bash
                .interpreter
                .read_input_stream(Path::new("/a"), false)
                .await;
            assert!(matches!(result, Err(crate::Error::ResourceLimit(_))));
            assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 0);
            assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        }
    }

    #[tokio::test]
    async fn input_admission_tiny_read_exact_boundary_and_failure_refund() {
        for (cap, succeeds) in [(1, false), (2, true)] {
            let mut bash = crate::Bash::builder()
                .limits(crate::ExecutionLimits::new().max_live_intermediate_bytes(cap))
                .build();
            bash.fs().write_file(Path::new("/a"), b"ab").await.unwrap();
            bash.interpreter.begin_execution_budget();
            let result = bash
                .interpreter
                .read_input_stream(Path::new("/a"), false)
                .await;
            if succeeds {
                let stream = result.unwrap();
                assert_eq!(stream.as_bytes(), b"ab");
                assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 2);
                drop(stream);
            } else {
                assert!(matches!(result, Err(crate::Error::ResourceLimit(_))));
            }
            assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        }
    }

    #[tokio::test]
    async fn input_admission_invalid_utf8_holds_both_representations() {
        // 2 raw bytes + "\u{fffd}b" (4 bytes) of lossy text.
        for (cap, succeeds) in [(5, false), (6, true)] {
            let mut bash = crate::Bash::builder()
                .limits(crate::ExecutionLimits::new().max_live_intermediate_bytes(cap))
                .build();
            bash.fs()
                .write_file(Path::new("/a"), b"\xffb")
                .await
                .unwrap();
            bash.interpreter.begin_execution_budget();
            let result = bash
                .interpreter
                .read_input_stream(Path::new("/a"), false)
                .await;
            if succeeds {
                let stream = result.unwrap();
                assert_eq!(stream.text_lossy(), "\u{fffd}b");
                assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 6);
                drop(stream);
            } else {
                assert!(matches!(result, Err(crate::Error::ResourceLimit(_))));
            }
            assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        }
    }

    #[tokio::test]
    async fn input_admission_preserves_missing_file_error() {
        let mut bash = crate::Bash::new();
        bash.interpreter.begin_execution_budget();
        assert!(
            bash.interpreter
                .read_input_stream(Path::new("/absent"), false)
                .await
                .is_err()
        );
        assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn input_admission_text_holds_one_copy_of_valid_text() {
        for newline in [false, true] {
            let mut bash = crate::Bash::new();
            bash.interpreter.begin_execution_budget();
            let stream = bash
                .interpreter
                .input_stream_from_text("a".into(), newline)
                .unwrap();
            let expected = if newline {
                b"a\n".as_slice()
            } else {
                b"a".as_slice()
            };
            assert_eq!(stream.as_bytes(), expected);
            let live = bash.interpreter.execution_budget.live_bytes_for_test();
            assert!(live >= expected.len() as u64);
            drop(stream);
            assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
        }
    }

    #[tokio::test]
    async fn input_admission_retains_fresh_stdin_storage() {
        let mut bash = crate::Bash::new();
        bash.fs().write_file(Path::new("/a"), b"ab").await.unwrap();
        bash.interpreter.begin_execution_budget();
        let redirect = ordinary_input(RedirectKind::Input);
        let setup = bash
            .interpreter
            .process_input_redirections(None, &[redirect], InputUse::of(StdinDemand::All))
            .await
            .unwrap();
        assert_eq!(setup.stdin.as_ref().unwrap().as_bytes(), b"ab");
        assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 2);
        drop(setup);
        assert_eq!(bash.interpreter.execution_budget.live_bytes_for_test(), 0);
    }
}
