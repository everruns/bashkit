//! Diffs as text: patches, statistics and lists of names.

use std::sync::Arc;

use crate::args::Parsed;
use crate::diff::{
    Bytes, Change, Edit, LineAlgorithm, LineOptions, RenameOptions, Side, Source, Status,
    is_binary, line_edits, parse_similarity, split_lines,
};
use crate::error::{GitError, Res, bail};
use crate::hash::{Oid, object_id};
use crate::ignore::Attr;
use crate::object::{MODE_GITLINK, MODE_LINK};
use crate::repo::Repo;

/// Options that every command with a diff takes.
pub(crate) const DIFF_OPTIONS: crate::args::Spec = "p|patch u no-patch! s U|unified? stat? shortstat \
    numstat name-only! name-status! raw summary z patch-with-stat! patch-with-raw! compact-summary \
    M|find-renames? C|find-copies? find-copies-harder no-renames! w|ignore-all-space \
    b|ignore-space-change ignore-space-at-eol ignore-cr-at-eol ignore-blank-lines color? \
    word-diff? word-diff-regex= color-words? full-index binary a|text abbrev? no-prefix! \
    default-prefix! src-prefix= dst-prefix= line-prefix= R exit-code quiet diff-filter= S= G= \
    pickaxe-all pickaxe-regex W|function-context inter-hunk-context= minimal histogram! patience! \
    diff-algorithm= indent-heuristic check relative? no-ext-diff! ext-diff textconv stat-width= \
    stat-name-width= stat-graph-width= stat-count= ignore-submodules? submodule? l= B|break-rewrites? \
    D|irreversible-delete X|dirstat? cumulative! dirstat-by-file? rename-empty find-object= max-depth= anchored= color-moved? color-moved-ws= ws-error-highlight= O= \
    rotate-to= skip-to= output= I|ignore-matching-lines= ita-invisible-in-index! \
    ita-visible-in-index! output-indicator-new= output-indicator-old= output-indicator-context=";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Formats {
    pub(crate) patch: bool,
    pub(crate) stat: bool,
    pub(crate) shortstat: bool,
    pub(crate) numstat: bool,
    pub(crate) name_only: bool,
    pub(crate) name_status: bool,
    pub(crate) raw: bool,
    pub(crate) summary: bool,
    pub(crate) check: bool,
    pub(crate) dirstat: bool,
    /// `-s`, or one of the above was given.
    pub(crate) set: bool,
    /// `-s`, and nothing after it that takes it back.
    pub(crate) silent: bool,
}

impl Formats {
    pub(crate) fn any(&self) -> bool {
        self.patch
            || self.stat
            || self.shortstat
            || self.numstat
            || self.name_only
            || self.name_status
            || self.raw
            || self.summary
            || self.check
            || self.dirstat
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WordMode {
    Plain,
    Color,
    Porcelain,
}

#[derive(Clone, Debug)]
pub(crate) struct DiffOptions {
    pub(crate) formats: Formats,
    pub(crate) context: usize,
    pub(crate) between: usize,
    pub(crate) lines: LineOptions,
    pub(crate) renames: Option<RenameOptions>,
    pub(crate) color: bool,
    pub(crate) words: Option<WordMode>,
    pub(crate) word_regex: Option<String>,
    pub(crate) full_index: bool,
    pub(crate) abbrev: Option<usize>,
    pub(crate) binary: bool,
    pub(crate) text: bool,
    pub(crate) prefixes: (String, String),
    /// `diff.mnemonicPrefix`: the prefixes say what is compared.
    pub(crate) mnemonic: bool,
    pub(crate) line_prefix: String,
    pub(crate) reverse: bool,
    pub(crate) exit_code: bool,
    pub(crate) quiet: bool,
    pub(crate) filter: Option<String>,
    pub(crate) pickaxe: Option<(bool, String)>,
    pub(crate) pickaxe_regex: bool,
    /// `-i` of `log`.
    pub(crate) pickaxe_fold: bool,
    pub(crate) pickaxe_all: bool,
    pub(crate) function_context: bool,
    pub(crate) nul: bool,
    pub(crate) relative: Option<String>,
    pub(crate) stat_width: usize,
    pub(crate) stat_name_width: Option<usize>,
    pub(crate) stat_graph_width: Option<usize>,
    pub(crate) stat_count: Option<usize>,
    pub(crate) compact_summary: bool,
    pub(crate) ignore_submodules: bool,
    /// `--submodule=log` and `=diff`, which show more than the commits.
    pub(crate) submodule_log: bool,
    /// `-D`: no content of files that are gone.
    pub(crate) no_deleted: bool,
    /// What stands before new, old and context lines.
    pub(crate) signs: [u8; 3],
    /// Mark whitespace errors in new, old and context lines.
    pub(crate) mark_spaces: [bool; 3],
    /// `-I`
    pub(crate) ignore_lines: Vec<regex::bytes::Regex>,
    pub(crate) find_object: Option<String>,
    /// The path to begin with, and whether those before it are left out.
    pub(crate) begin: Option<(String, bool)>,
    /// It has to be among those that changed.
    pub(crate) strict_begin: bool,
    /// `-O`: patterns of paths, in the order to show them.
    pub(crate) order: Option<String>,
    pub(crate) dirstat: Dirstat,
    /// `--cc` rather than `-c`.
    pub(crate) dense: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Weigh {
    Bytes,
    Lines,
    Files,
}

/// How `--dirstat` counts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dirstat {
    by: Weigh,
    cumulative: bool,
    permille: usize,
}

impl Dirstat {
    fn read(&mut self, text: &str) -> Result<(), String> {
        let mut wrong = String::new();
        for word in text.split(',').filter(|w| !w.is_empty()) {
            match word {
                "changes" => self.by = Weigh::Bytes,
                "lines" => self.by = Weigh::Lines,
                "files" => self.by = Weigh::Files,
                "cumulative" => self.cumulative = true,
                "noncumulative" => self.cumulative = false,
                _ if word.starts_with(|c: char| c.is_ascii_digit()) => match word.parse::<f64>() {
                    Ok(n) if n < 1e6 => self.permille = (n * 10.0) as usize,
                    _ => wrong.push_str(&format!(
                        "  Failed to parse dirstat cut-off percentage '{word}'\n"
                    )),
                },
                _ => wrong.push_str(&format!("  Unknown dirstat parameter '{word}'\n")),
            }
        }
        if wrong.is_empty() { Ok(()) } else { Err(wrong) }
    }
}

impl DiffOptions {
    /// The prefixes for `diff.mnemonicPrefix`, where nothing else sets them.
    pub(crate) fn name_sides(&mut self, old: &str, new: &str) {
        if self.mnemonic {
            self.prefixes = (old.into(), new.into());
        }
    }

    /// `plumbing`: commands that do not read the `diff.*` settings for people.
    pub(crate) fn from_config(repo: &Repo, plumbing: bool) -> Res<Self> {
        let config = &repo.config;
        let conf = |key: &str| if plumbing { None } else { config.get(key) };
        let renames = match conf("diff.renames") {
            Some("copies" | "copy") => Some(RenameOptions {
                copies: true,
                ..Default::default()
            }),
            Some(v) if crate::config::parse_bool(v) == Some(false) => None,
            _ if plumbing => None,
            _ => Some(RenameOptions::default()),
        };
        let mut this = Self {
            formats: Formats::default(),
            context: conf("diff.context")
                .and_then(|v| v.parse().ok())
                .unwrap_or(3),
            between: conf("diff.interhunkcontext")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            lines: LineOptions {
                indent_heuristic: config.bool("diff.indentheuristic") != Some(false),
                ..Default::default()
            },
            renames,
            color: false,
            words: None,
            word_regex: None,
            full_index: false,
            abbrev: None,
            binary: false,
            text: false,
            prefixes: ("a/".into(), "b/".into()),
            mnemonic: false,
            line_prefix: String::new(),
            reverse: false,
            exit_code: false,
            quiet: false,
            filter: None,
            pickaxe: None,
            pickaxe_regex: false,
            pickaxe_fold: false,
            pickaxe_all: false,
            function_context: false,
            nul: false,
            relative: None,
            stat_width: repo
                .host
                .var_set("COLUMNS")
                .and_then(|c| c.parse().ok())
                .filter(|c| *c > 0)
                .unwrap_or(80),
            stat_name_width: None,
            stat_graph_width: conf("diff.statgraphwidth").and_then(|v| v.parse().ok()),
            stat_count: None,
            compact_summary: false,
            ignore_submodules: false,
            submodule_log: conf("diff.submodule").is_some_and(|v| v != "short"),
            no_deleted: false,
            signs: *b"+- ",
            mark_spaces: [true, false, false],
            ignore_lines: Vec::new(),
            find_object: None,
            begin: None,
            strict_begin: false,
            order: conf("diff.orderfile").map(str::to_string),
            dense: true,
            dirstat: Dirstat {
                by: Weigh::Bytes,
                cumulative: false,
                permille: 30,
            },
        };
        if let Some(text) = conf("diff.dirstat") {
            let _ = this.dirstat.read(text);
        }
        if let Some(text) = conf("diff.wserrorhighlight")
            && let Some(marks) = mark_spaces(text)
        {
            this.mark_spaces = marks;
        }
        if let Some(limit) = conf("diff.renamelimit").and_then(|v| v.parse().ok())
            && let Some(renames) = &mut this.renames
        {
            renames.limit = if limit == 0 { usize::MAX } else { limit };
        }
        if let Some(name) = conf("diff.algorithm") {
            this.lines.algorithm = algorithm(name)?;
        }
        if !plumbing {
            this.mnemonic = config.bool("diff.mnemonicprefix") == Some(true);
            if config.bool("diff.noprefix") == Some(true) {
                this.mnemonic = false;
                this.prefixes = Default::default();
            }
            if let Some(p) = config.get("diff.srcprefix") {
                this.prefixes.0 = p.into();
                this.mnemonic = false;
            }
            if let Some(p) = config.get("diff.dstprefix") {
                this.prefixes.1 = p.into();
                this.mnemonic = false;
            }
            // Output goes to a program or a file here, so `auto` is off.
            this.color = matches!(
                config.get("color.diff").or(config.get("color.ui")),
                Some("always")
            );
        }
        Ok(this)
    }

    /// Take over what was given on the command line.
    pub(crate) fn apply(&mut self, repo: &Repo, given: &Parsed) -> Res<()> {
        let f = &mut self.formats;
        for (name, value) in &given.given {
            let v = value.as_deref();
            let number = |what: &str| -> Res<usize> {
                v.and_then(|v| v.parse().ok()).ok_or_else(|| {
                    GitError::error(129, format!("{what} expects a numerical value"))
                })
            };
            let set = |f: &mut Formats, change: fn(&mut Formats)| {
                f.set = true;
                change(f);
            };
            match name.as_str() {
                "patch" | "u" => set(f, |f| f.patch = true),
                "no-patch" | "s" => {
                    *f = Formats {
                        set: true,
                        silent: true,
                        ..Default::default()
                    }
                }
                "unified" => {
                    if v.is_some() {
                        self.context = number("--unified")?;
                    }
                    set(f, |f| f.patch = true);
                }
                "stat" => {
                    set(f, |f| f.stat = true);
                    let mut parts = v.unwrap_or("").split(',');
                    if v.is_some_and(|v| {
                        v.split(',')
                            .any(|n| n.is_empty() || n.bytes().any(|b| !b.is_ascii_digit()))
                    }) {
                        return Err(GitError::error(
                            129,
                            format!("invalid --stat value: {}", v.unwrap_or("")),
                        ));
                    }
                    if let Some(n) = parts.next().and_then(|n| n.parse().ok()) {
                        self.stat_width = n;
                    }
                    if let Some(n) = parts.next().and_then(|n| n.parse().ok()) {
                        self.stat_name_width = Some(n);
                    }
                    if let Some(n) = parts.next().and_then(|n| n.parse().ok()) {
                        self.stat_count = Some(n);
                    }
                }
                "stat-width" => {
                    self.stat_width = number("--stat-width")?;
                    set(f, |f| f.stat = true);
                }
                "stat-name-width" => {
                    self.stat_name_width = Some(number("--stat-name-width")?);
                    set(f, |f| f.stat = true);
                }
                "stat-graph-width" => {
                    self.stat_graph_width = Some(number("--stat-graph-width")?);
                    set(f, |f| f.stat = true);
                }
                "stat-count" => {
                    self.stat_count = Some(number("--stat-count")?);
                    set(f, |f| f.stat = true);
                }
                "no-stat" => f.stat = false,
                "shortstat" => set(f, |f| f.shortstat = true),
                "numstat" => set(f, |f| f.numstat = true),
                "name-only" => set(f, |f| f.name_only = true),
                "name-status" => set(f, |f| f.name_status = true),
                "raw" => set(f, |f| f.raw = true),
                "summary" => set(f, |f| f.summary = true),
                "check" => set(f, |f| f.check = true),
                "compact-summary" => {
                    set(f, |f| f.stat = true);
                    self.compact_summary = true;
                }
                "patch-with-stat" => set(f, |f| (f.patch, f.stat) = (true, true)),
                "patch-with-raw" => set(f, |f| (f.patch, f.raw) = (true, true)),
                "z" => self.nul = true,
                "find-renames" | "find-copies" => {
                    let copies = name == "find-copies";
                    let Some(threshold) = parse_similarity(v.unwrap_or("")) else {
                        return Err(GitError::error(129, format!("invalid argument to {name}")));
                    };
                    let old = self.renames.unwrap_or_default();
                    self.renames = Some(RenameOptions {
                        threshold,
                        harder: old.harder
                            || (copies && old.copies && given.count("find-copies") > 1),
                        copies: copies || old.copies,
                        ..old
                    });
                }
                "find-copies-harder" => {
                    self.renames = Some(RenameOptions {
                        copies: true,
                        harder: true,
                        ..self.renames.unwrap_or_default()
                    });
                }
                "no-renames" | "no-find-renames" => self.renames = None,
                "l" => {
                    let limit = number("-l")?;
                    if let Some(r) = &mut self.renames {
                        r.limit = if limit == 0 { usize::MAX } else { limit };
                    }
                }
                "ignore-all-space" => self.lines.whitespace.all = true,
                "ignore-space-change" => self.lines.whitespace.amount = true,
                "ignore-space-at-eol" => self.lines.whitespace.at_eol = true,
                "ignore-cr-at-eol" => self.lines.whitespace.cr_at_eol = true,
                "ignore-blank-lines" => self.lines.whitespace.blank_lines = true,
                "color" => {
                    self.color = match v {
                        None | Some("always") => true,
                        Some("never" | "auto" | "false") => false,
                        Some(_) => {
                            return Err(GitError::error(
                                129,
                                "option `color' expects \"always\", \"auto\", or \"never\"",
                            ));
                        }
                    }
                }
                "no-color" => self.color = false,
                "word-diff" => {
                    self.words = match v {
                        None | Some("plain") => Some(WordMode::Plain),
                        Some("color") => {
                            self.color = true;
                            Some(WordMode::Color)
                        }
                        Some("porcelain") => Some(WordMode::Porcelain),
                        Some("none") => None,
                        Some(v) => {
                            return Err(GitError::error(
                                129,
                                format!("bad --word-diff argument: {v}"),
                            ));
                        }
                    };
                }
                "color-words" => {
                    self.color = true;
                    self.words = Some(WordMode::Color);
                    if v.is_some() {
                        self.word_regex = v.map(str::to_string);
                    }
                }
                "word-diff-regex" => {
                    self.words = self.words.or(Some(WordMode::Plain));
                    self.word_regex = v.map(str::to_string);
                }
                "full-index" => self.full_index = true,
                "binary" => {
                    self.binary = true;
                    set(f, |f| f.patch = true);
                }
                "text" => self.text = true,
                "no-text" => self.text = false,
                "abbrev" => {
                    self.abbrev = Some(match v {
                        Some(_) => number("--abbrev")?.clamp(4, 40),
                        None => 7,
                    });
                }
                "no-abbrev" => self.abbrev = Some(40),
                "no-prefix" => {
                    self.mnemonic = false;
                    self.prefixes = Default::default();
                }
                "default-prefix" => {
                    self.mnemonic = false;
                    self.prefixes = ("a/".into(), "b/".into());
                }
                "src-prefix" => {
                    self.mnemonic = false;
                    self.prefixes.0 = v.unwrap_or("").into();
                }
                "dst-prefix" => {
                    self.mnemonic = false;
                    self.prefixes.1 = v.unwrap_or("").into();
                }
                "line-prefix" => self.line_prefix = v.unwrap_or("").into(),
                "R" => self.reverse = true,
                "exit-code" => self.exit_code = true,
                "quiet" => {
                    self.quiet = true;
                    self.exit_code = true;
                }
                "diff-filter" => {
                    let wrong = v.and_then(|v| {
                        v.chars()
                            .find(|c| !"ACDMRTUXB*".contains(c.to_ascii_uppercase()))
                    });
                    if let (Some(c), Some(v)) = (wrong, v) {
                        return Err(GitError::error(
                            129,
                            format!("unknown change class '{c}' in --diff-filter={v}"),
                        ));
                    }
                    self.filter = v.map(str::to_string);
                }
                "S" | "G" if v == Some("") => {
                    return Err(GitError::error(
                        129,
                        format!("-{name} requires a non-empty argument"),
                    ));
                }
                "S" | "G" => self.pickaxe = Some((name == "G", v.unwrap_or("").to_string())),
                "pickaxe-regex" => self.pickaxe_regex = true,
                "pickaxe-all" => self.pickaxe_all = true,
                "function-context" => self.function_context = true,
                "inter-hunk-context" => self.between = number("--inter-hunk-context")?,
                "minimal" => self.lines.algorithm = LineAlgorithm::Minimal,
                "histogram" | "patience" => self.lines.algorithm = LineAlgorithm::Histogram,
                "diff-algorithm" => self.lines.algorithm = algorithm(v.unwrap_or(""))?,
                "indent-heuristic" => self.lines.indent_heuristic = true,
                "no-indent-heuristic" => self.lines.indent_heuristic = false,
                "relative" => {
                    let dir = match v {
                        Some(v) => v.to_string(),
                        None => repo.prefix.clone(),
                    };
                    self.relative = Some(dir);
                }
                "no-relative" => self.relative = None,
                "ignore-submodules" => {
                    self.ignore_submodules = matches!(v, None | Some("all"));
                }
                // They change nothing here: no program is ever run for a diff.
                "no-ext-diff"
                | "ext-diff"
                | "textconv"
                | "no-textconv"
                | "no-binary"
                | "no-exit-code"
                | "no-compact-summary"
                | "no-color-moved"
                | "color-moved"
                | "color-moved-ws"
                | "output"
                | "ita-invisible-in-index"
                | "ita-visible-in-index" => {}
                "irreversible-delete" => self.no_deleted = true,
                "dirstat" | "cumulative" | "dirstat-by-file" => {
                    set(f, |f| f.dirstat = true);
                    match name.as_str() {
                        "cumulative" => self.dirstat.cumulative = true,
                        "dirstat-by-file" => self.dirstat.by = Weigh::Files,
                        _ => {}
                    }
                    if let Err(wrong) = self.dirstat.read(v.unwrap_or("")) {
                        bail!("Failed to parse --dirstat/-X option parameter:\n{wrong}");
                    }
                }
                "rename-empty" | "no-rename-empty" => {
                    if let Some(r) = &mut self.renames {
                        r.skip_empty = name.starts_with("no-");
                    }
                }
                "find-object" => self.find_object = v.map(str::to_string),
                "O" => self.order = v.map(str::to_string),
                "rotate-to" | "skip-to" => {
                    self.begin = v.map(|v| (v.to_string(), name == "skip-to"));
                }
                "ignore-matching-lines" => {
                    let text = v.unwrap_or("");
                    let regex = regex::bytes::Regex::new(text).map_err(|_| {
                        GitError::error(129, format!("invalid regex given to -I: '{text}'"))
                    })?;
                    self.ignore_lines.push(regex);
                }
                "submodule" => {
                    self.submodule_log = match v {
                        Some("short") => false,
                        None | Some("log" | "diff") => true,
                        Some(v) => {
                            return Err(GitError::error(
                                129,
                                format!("failed to parse --submodule option parameter: '{v}'"),
                            ));
                        }
                    }
                }
                "no-submodule" => self.submodule_log = false,
                "output-indicator-new" | "output-indicator-old" | "output-indicator-context" => {
                    let [sign] = v.unwrap_or("").as_bytes() else {
                        return Err(GitError::error(
                            129,
                            format!("{name} expects a character, got '{}'", v.unwrap_or("")),
                        ));
                    };
                    let at = ["new", "old", "context"]
                        .iter()
                        .position(|n| name.ends_with(n))
                        .unwrap_or(0);
                    self.signs[at] = *sign;
                }
                "ws-error-highlight" => {
                    let text = v.unwrap_or("");
                    let Some(marks) = mark_spaces(text) else {
                        return Err(GitError::error(
                            129,
                            format!("unknown value after ws-error-highlight={text}"),
                        ));
                    };
                    self.mark_spaces = marks;
                }
                "break-rewrites" | "max-depth" | "anchored" => {
                    let shown = if name.len() == 1 {
                        format!("-{name}")
                    } else {
                        format!("--{name}")
                    };
                    bail!("option '{shown}' is not supported");
                }
                _ => {}
            }
        }
        // One of these leaves no room for another kind of output.
        let f = &mut self.formats;
        let shown =
            f.patch || f.stat || f.shortstat || f.numstat || f.raw || f.summary || f.dirstat;
        let silent = f.silent && !shown;
        if usize::from(f.name_only)
            + usize::from(f.name_status)
            + usize::from(f.check)
            + usize::from(silent)
            > 1
        {
            bail!(
                "options '--name-only', '--name-status', '--check', and '-s' cannot be used together"
            );
        }
        if f.name_only || f.name_status || f.check {
            *f = Formats {
                set: f.set,
                name_only: f.name_only,
                name_status: f.name_status,
                check: f.check,
                ..Default::default()
            };
        }
        if self.quiet {
            self.formats = Formats {
                set: true,
                ..Default::default()
            };
        }
        Ok(())
    }

    fn paint(&self, color: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\x1b[{color}m{text}\x1b[m")
        } else {
            text.to_string()
        }
    }
}

/// Which lines `--ws-error-highlight` marks errors in: new, old, context.
fn mark_spaces(text: &str) -> Option<[bool; 3]> {
    let mut marks = [false; 3];
    for word in text.split(',') {
        match word {
            "none" => marks = [false; 3],
            "default" => marks = [true, false, false],
            "all" => marks = [true; 3],
            "new" => marks[0] = true,
            "old" => marks[1] = true,
            "context" => marks[2] = true,
            _ => return None,
        }
    }
    Some(marks)
}

pub(crate) fn algorithm(name: &str) -> Res<LineAlgorithm> {
    Ok(match name {
        "myers" | "default" => LineAlgorithm::Myers,
        "minimal" => LineAlgorithm::Minimal,
        "histogram" | "patience" => LineAlgorithm::Histogram,
        _ => {
            return Err(GitError::error(
                129,
                "option diff-algorithm accepts \"myers\", \"minimal\", \"patience\" and \"histogram\"",
            ));
        }
    })
}

/// Two contents and the lines that differ.
pub(crate) struct Compared {
    pub(crate) old: Bytes,
    pub(crate) new: Bytes,
    pub(crate) binary: bool,
    /// Those that count.
    pub(crate) edits: Vec<Edit>,
    /// Those that do not, by `-I` or `--ignore-blank-lines`. They show where
    /// they are near others.
    ignored: Vec<Edit>,
}

impl Compared {
    pub(crate) fn added(&self) -> usize {
        self.edits.iter().map(|e| e.new.len()).sum()
    }
    pub(crate) fn deleted(&self) -> usize {
        self.edits.iter().map(|e| e.old.len()).sum()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Stat {
    pub(crate) name: String,
    /// `--compact-summary`: what else happened to the file.
    pub(crate) note: &'static str,
    /// Added and deleted lines, or sizes in bytes.
    pub(crate) binary: bool,
    pub(crate) unmerged: bool,
    pub(crate) added: usize,
    pub(crate) deleted: usize,
    pub(crate) changed: bool,
}

impl Repo {
    /// Apply renames, filters and the direction to a list of changes.
    pub(crate) async fn refine(
        &self,
        changes: Vec<Change>,
        options: &DiffOptions,
        unchanged: &[Side],
    ) -> Res<Vec<Change>> {
        let mut changes = changes;
        if options.ignore_submodules {
            changes.retain(|c| {
                [&c.old, &c.new]
                    .iter()
                    .any(|s| s.as_ref().is_some_and(|s| s.mode != MODE_GITLINK))
            });
        }
        if let Some(dir) = &options.relative {
            changes.retain(|c| c.path().starts_with(dir.as_str()));
        }
        if options.reverse {
            changes = changes.into_iter().map(Change::reversed).collect();
        }
        if let Some(renames) = options.renames {
            changes = self.find_renames(changes, renames, unchanged).await?;
        }
        if let Some((regex, text)) = &options.pickaxe {
            let mut kept = Vec::new();
            for change in &changes {
                if self.pickaxe(change, *regex, text, options).await? {
                    kept.push(change.clone());
                }
            }
            if kept.is_empty() || !options.pickaxe_all {
                changes = kept;
            }
        }
        if let Some(filter) = &options.filter {
            let wanted = |c: &Change| {
                let letter = c.status.letter();
                let has_upper = filter.chars().any(|c| c.is_ascii_uppercase());
                if filter.contains(letter.to_ascii_lowercase()) {
                    return false;
                }
                !has_upper || filter.contains(letter)
            };
            if !filter.contains('*') || !changes.iter().any(wanted) {
                changes.retain(wanted);
            }
        }
        if let Some(name) = &options.find_object {
            let Some(oid) = self.try_rev(name).await? else {
                return Err(GitError::error(129, format!("unable to resolve '{name}'")));
            };
            changes.retain(|c| {
                [&c.old, &c.new]
                    .iter()
                    .any(|s| s.as_ref().is_some_and(|s| s.oid == oid))
            });
        }
        if let Some(name) = options.order.as_ref().filter(|_| !changes.is_empty()) {
            let path = match name.starts_with('/') {
                true => self.host.resolve(name),
                false => match &self.work_tree {
                    Some(top) => bashkit::vfs_join(top, format!("{}{name}", self.prefix)),
                    None => self.host.resolve(name),
                },
            };
            let Some(text) = self.host.read_opt(&path).await? else {
                bail!("could not read orderfile '{name}': No such file or directory");
            };
            let text = String::from_utf8_lossy(&text).into_owned();
            let patterns: Vec<&str> = text
                .lines()
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect();
            self.host
                .tick((patterns.len() * changes.len()) as u64 / 8)
                .await?;
            changes.sort_by_cached_key(|c| {
                let path = c.path();
                let ends = path.match_indices('/').map(|(n, _)| n);
                let names: Vec<&str> = ends.map(|n| &path[..n]).chain([path]).collect();
                patterns
                    .iter()
                    .position(|p| {
                        names
                            .iter()
                            .any(|n| crate::ignore::wildmatch(p, n, false, false))
                    })
                    .unwrap_or(patterns.len())
            });
        }
        if let Some((path, skip)) = options.begin.as_ref().filter(|_| !changes.is_empty()) {
            match changes
                .iter()
                .position(|c| c.path() == path || !options.strict_begin && c.path() > path.as_str())
            {
                Some(at) if *skip => drop(changes.drain(..at)),
                Some(at) => changes.rotate_left(at),
                None if options.strict_begin => bail!("No such path '{path}' in the diff"),
                None => {}
            }
        }
        Ok(changes)
    }

    async fn pickaxe(
        &self,
        change: &Change,
        lines: bool,
        text: &str,
        options: &DiffOptions,
    ) -> Res<bool> {
        if change.status == Status::Unmerged {
            return Ok(false);
        }
        let (old, new) = self.sides(change).await?;
        let regex = |text: &str| {
            regex::bytes::RegexBuilder::new(text)
                .multi_line(true)
                .case_insensitive(options.pickaxe_fold)
                .build()
                .map_err(|e| crate::error::fatal!("invalid regex: {e}"))
        };
        if lines {
            let regex = regex(text)?;
            if is_binary(&old) || is_binary(&new) {
                return Ok(options.text && (regex.is_match(&old) || regex.is_match(&new)));
            }
            let (a, b) = (split_lines(&old), split_lines(&new));
            let trim = |l: &[u8]| {
                l.strip_suffix(b"\n")
                    .map(<[u8]>::to_vec)
                    .unwrap_or(l.to_vec())
            };
            return Ok(line_edits(&a, &b, options.lines).iter().any(|e| {
                a[e.old.clone()].iter().any(|l| regex.is_match(&trim(l)))
                    || b[e.new.clone()].iter().any(|l| regex.is_match(&trim(l)))
            }));
        }
        self.host
            .tick(1 + (old.len() + new.len()) as u64 / 1024)
            .await?;
        let regex = if options.pickaxe_regex {
            regex(text)?
        } else {
            regex(&regex::escape(text))?
        };
        Ok(regex.find_iter(&old).count() != regex.find_iter(&new).count())
    }

    async fn sides(&self, change: &Change) -> Res<(Bytes, Bytes)> {
        let empty = || Arc::new(Vec::new());
        let old = match &change.old {
            Some(side) => self.content(side).await?,
            None => empty(),
        };
        let new = match &change.new {
            Some(side) => self.content(side).await?,
            None => empty(),
        };
        Ok((old, new))
    }

    pub(crate) async fn compare_sides(
        &self,
        change: &Change,
        options: &DiffOptions,
    ) -> Res<Compared> {
        let (old, new) = self.sides(change).await?;
        let _lease = self.host.lease(old.len() + new.len())?;
        let mut binary = !options.text && (is_binary(&old) || is_binary(&new));
        if !options.text
            && let Some(attr) = self.attrs_of(change.path()).await?.get("diff")
        {
            binary = match attr {
                Attr::Set => false,
                Attr::Unset => true,
                Attr::Value(driver) => match self.config.bool(&format!("diff.{driver}.binary")) {
                    Some(b) => b,
                    None => binary,
                },
            };
        }
        let (mut edits, mut ignored) = (Vec::new(), Vec::new());
        if !binary && old != new {
            let (a, b) = (split_lines(&old), split_lines(&new));
            // The worst case grows with the square of the changes, and the
            // library bounds that; this charges for the size.
            self.host.tick(1 + (a.len() + b.len()) as u64 / 8).await?;
            let _lines = self.host.lease((a.len() + b.len()) * 40)?;
            edits = line_edits(&a, &b, options.lines);
            let all = |e: &Edit, hit: &dyn Fn(&[u8]) -> bool| {
                a[e.old.clone()].iter().all(|l| hit(l)) && b[e.new.clone()].iter().all(|l| hit(l))
            };
            let blank = |l: &[u8]| l.iter().all(|b| b.is_ascii_whitespace());
            let listed = |l: &[u8]| options.ignore_lines.iter().any(|r| r.is_match(l));
            if options.lines.whitespace.blank_lines || !options.ignore_lines.is_empty() {
                (ignored, edits) = edits.into_iter().partition(|e| {
                    options.lines.whitespace.blank_lines && all(e, &blank)
                        || !options.ignore_lines.is_empty() && all(e, &listed)
                });
            }
        }
        Ok(Compared {
            old,
            new,
            binary,
            edits,
            ignored,
        })
    }

    fn strip<'a>(&self, path: &'a str, options: &DiffOptions) -> &'a str {
        options
            .relative
            .as_deref()
            .and_then(|dir| path.strip_prefix(dir))
            .map_or(path, |p| p.trim_start_matches('/'))
    }

    async fn hex(&self, oid: &Oid, options: &DiffOptions, full: bool) -> Res<String> {
        if full {
            return Ok(oid.hex());
        }
        let len = match options.abbrev {
            Some(len) => len,
            None => self.abbrev_len().await?,
        };
        if oid.is_zero() {
            return Ok("0".repeat(len));
        }
        self.odb.abbrev(oid, len).await
    }

    /// Print the changes in all formats that were asked for. Returns whether
    /// `--check` found something.
    pub(crate) async fn print_changes(
        &self,
        changes: &[Change],
        options: &DiffOptions,
        raw_abbrev: bool,
    ) -> Res<bool> {
        let f = options.formats;
        let mut problem = false;
        let end = if options.nul { '\0' } else { '\n' };
        let sep = if options.nul { '\0' } else { '\t' };
        let quote = |path: &str| match options.nul {
            true => self.strip(path, options).to_string(),
            false => self.quote(self.strip(path, options)),
        };
        let prefix = &options.line_prefix;
        if f.raw || f.name_status || f.name_only {
            for change in changes {
                let mut line = prefix.clone();
                if f.name_only && !f.raw && !f.name_status {
                    line.push_str(&quote(change.path()));
                    line.push(end);
                    self.host.out(line).await?;
                    continue;
                }
                if f.raw {
                    let side =
                        |s: &Option<Side>| s.as_ref().map_or((0, Oid::ZERO), |s| (s.mode, s.oid));
                    let (old, new) = (side(&change.old), side(&change.new));
                    let full = !raw_abbrev && options.abbrev.is_none();
                    line.push_str(&format!(
                        ":{:06o} {:06o} {} {} ",
                        old.0,
                        new.0,
                        self.hex(&old.1, options, full).await?,
                        self.hex(&new.1, options, full).await?
                    ));
                }
                line.push(change.status.letter());
                let moved = matches!(change.status, Status::Renamed | Status::Copied);
                if moved {
                    line.push_str(&format!("{:03}", change.score));
                    line.push(sep);
                    line.push_str(&quote(change.old_path()));
                }
                line.push(sep);
                line.push_str(&quote(change.path()));
                line.push(end);
                self.host.out(line).await?;
            }
        }
        let mut seen = f.raw || f.name_status || f.name_only;
        if f.stat || f.shortstat || f.numstat {
            let mut stats = Vec::new();
            for change in changes {
                stats.push(self.stat_of(change, options).await?);
            }
            if f.numstat {
                for (stat, change) in stats.iter().zip(changes) {
                    if stat.unmerged {
                        self.host
                            .out(format!("{prefix}0\t0\t{}{end}", quote(change.path())))
                            .await?;
                        continue;
                    }
                    if !stat.changed {
                        continue;
                    }
                    let (a, d) = match stat.binary {
                        true => ("-".into(), "-".into()),
                        false => (stat.added.to_string(), stat.deleted.to_string()),
                    };
                    let moved = matches!(change.status, Status::Renamed | Status::Copied);
                    let name = match (options.nul, moved) {
                        (true, true) => {
                            format!("\0{}\0{}", quote(change.old_path()), quote(change.path()))
                        }
                        (true, false) => quote(change.path()),
                        _ => stat.name.clone(),
                    };
                    self.host
                        .out(format!("{prefix}{a}\t{d}\t{name}{end}"))
                        .await?;
                }
            }
            if f.stat {
                self.host.out(render_stat(&stats, options)).await?;
            }
            if f.stat || f.shortstat {
                self.host.out(short_stat(&stats, prefix)).await?;
            }
            seen = true;
        }
        if f.dirstat {
            self.print_dirstat(changes, options).await?;
            seen = true;
        }
        if f.summary {
            for change in changes {
                self.host.out(self.summary_line(change, options)).await?;
            }
            seen = true;
        }
        if f.check {
            for change in changes {
                problem |= self.check_whitespace(change, options).await?;
            }
        }
        if f.patch {
            if seen && !changes.is_empty() {
                self.host
                    .out(format!("{prefix}{}", if options.nul { '\0' } else { '\n' }))
                    .await?;
            }
            for change in changes {
                let patch = self.patch(change, options).await?;
                self.host.out(prefixed(&patch, prefix)).await?;
            }
        }
        Ok(problem)
    }

    pub(crate) async fn stat_of(&self, change: &Change, options: &DiffOptions) -> Res<Stat> {
        let moved = matches!(change.status, Status::Renamed | Status::Copied);
        let name = if moved || change.old.is_some() && change.old_path() != change.path() {
            rename_name(
                self.strip(change.old_path(), options),
                self.strip(change.path(), options),
                |p| self.quote(p),
            )
        } else {
            self.quote(self.strip(change.path(), options))
        };
        let mut stat = Stat {
            name,
            note: "",
            binary: false,
            unmerged: false,
            added: 0,
            deleted: 0,
            changed: true,
        };
        if change.status == Status::Unmerged {
            stat.unmerged = true;
            return Ok(stat);
        }
        if options.compact_summary {
            stat.note = match (&change.old, &change.new) {
                (None, Some(s)) if s.mode == crate::object::MODE_EXEC => " (new +x)",
                (None, Some(s)) if s.mode == MODE_LINK => " (new +l)",
                (None, _) => " (new)",
                (_, None) => " (gone)",
                (Some(a), Some(b)) if a.mode != b.mode && b.mode == crate::object::MODE_EXEC => {
                    " (mode +x)"
                }
                (Some(a), Some(b)) if a.mode != b.mode && a.mode == crate::object::MODE_EXEC => {
                    " (mode -x)"
                }
                _ => "",
            };
        }
        let c = self.compare_sides(change, options).await?;
        if c.binary {
            stat.binary = true;
            stat.added = c.new.len();
            stat.deleted = c.old.len();
        } else {
            stat.added = c.added();
            stat.deleted = c.deleted();
        }
        let modes = |s: &Option<Side>| s.as_ref().map(|s| s.mode);
        stat.changed = c.old != c.new && (c.binary || !c.edits.is_empty())
            || moved
            || modes(&change.old) != modes(&change.new);
        Ok(stat)
    }

    fn summary_line(&self, change: &Change, options: &DiffOptions) -> String {
        let name = |p: &str| self.quote(self.strip(p, options));
        let p = &options.line_prefix;
        match (change.status, &change.old, &change.new) {
            (Status::Added, _, Some(s)) => {
                format!("{p} create mode {:06o} {}\n", s.mode, name(&s.path))
            }
            (Status::Deleted, Some(s), _) => {
                format!("{p} delete mode {:06o} {}\n", s.mode, name(&s.path))
            }
            (status, Some(a), Some(b)) => {
                let mut out = String::new();
                let moved = matches!(status, Status::Renamed | Status::Copied);
                if moved {
                    let verb = if status == Status::Renamed {
                        "rename"
                    } else {
                        "copy"
                    };
                    let names = rename_name(
                        self.strip(&a.path, options),
                        self.strip(&b.path, options),
                        |p| self.quote(p),
                    );
                    out.push_str(&format!("{p} {verb} {names} ({}%)\n", change.score));
                }
                if a.mode != b.mode && status != Status::Unmerged {
                    out.push_str(&format!("{p} mode change {:06o} => {:06o}", a.mode, b.mode));
                    if !moved {
                        out.push_str(&format!(" {}", name(&b.path)));
                    }
                    out.push('\n');
                }
                out
            }
            _ => String::new(),
        }
    }

    async fn check_whitespace(&self, change: &Change, options: &DiffOptions) -> Res<bool> {
        let c = self.compare_sides(change, options).await?;
        if c.binary {
            return Ok(false);
        }
        let rule = self.whitespace_rule(change.path()).await?;
        let lines = split_lines(&c.new);
        let mut found = false;
        let path = self.quote(self.strip(change.path(), options));
        for n in c.edits.iter().flat_map(|e| e.new.clone()) {
            let text = lines[n].strip_suffix(b"\n").unwrap_or(lines[n]);
            let what = rule.check(lines[n]);
            let marker = [&b"<<<<<<<"[..], b"=======", b">>>>>>>", b"|||||||"]
                .iter()
                .any(|m| text.starts_with(m) && text.get(7).is_none_or(u8::is_ascii_whitespace));
            if marker {
                self.host
                    .out(format!("{path}:{}: leftover conflict marker\n", n + 1))
                    .await?;
                found = true;
            }
            if what != 0 {
                let mut out =
                    format!("{path}:{}: {}.\n+", n + 1, crate::ws::describe(what)).into_bytes();
                out.extend_from_slice(text);
                out.push(b'\n');
                self.host.out(out).await?;
                found = true;
            }
        }
        let blank = |l: &&[u8]| l.iter().all(|b| b.is_ascii_whitespace());
        let at_end = lines.iter().rev().take_while(|l| blank(l)).count();
        if at_end > 0 && rule.bits & crate::ws::AT_EOF != 0 {
            let first = lines.len() - at_end;
            if c.edits.iter().any(|e| e.new.contains(&first)) {
                self.host
                    .out(format!("{path}:{}: new blank line at EOF.\n", first + 1))
                    .await?;
                found = true;
            }
        }
        Ok(found)
    }

    /// The share of the changes that each directory has.
    async fn print_dirstat(&self, changes: &[Change], options: &DiffOptions) -> Res<()> {
        let mut files: Vec<(String, usize)> = Vec::new();
        for change in changes {
            let path = self.strip(change.path(), options).to_string();
            let weight = match options.dirstat.by {
                Weigh::Lines => {
                    let stat = self.stat_of(change, options).await?;
                    let lines = stat.added + stat.deleted;
                    // As many bytes as may be in a line.
                    if stat.binary {
                        lines.div_ceil(64)
                    } else {
                        lines
                    }
                }
                by => {
                    let (old, new) = self.sides(change).await?;
                    if change.old.is_some() && change.new.is_some() && old == new {
                        0
                    } else if by == Weigh::Files {
                        1
                    } else {
                        let (copied, added) = match (&change.old, &change.new) {
                            (Some(_), Some(_)) => crate::diff::copied_and_added(&old, &new),
                            _ => (0, new.len()),
                        };
                        (old.len().saturating_sub(copied) + added).max(1)
                    }
                }
            };
            files.push((path, weight));
        }
        files.sort();
        let total: usize = files.iter().map(|f| f.1).sum();
        if total > 0 {
            let mut out = String::new();
            gather(&mut files.iter().peekable(), "", total, options, &mut out);
            self.host.out(out).await?;
        }
        Ok(())
    }

    async fn side_oid(&self, side: &Option<Side>, content: &Bytes) -> Oid {
        match side {
            None => Oid::ZERO,
            // What was piped in has no name.
            Some(s) if s.path == "-" && matches!(s.source, Source::Memory(_)) => Oid::ZERO,
            Some(s) if s.oid.is_zero() || matches!(s.source, Source::Memory(_)) => {
                object_id("blob", content).unwrap_or_default()
            }
            Some(s) => s.oid,
        }
    }

    /// One file of a patch.
    pub(crate) async fn patch(&self, change: &Change, options: &DiffOptions) -> Res<Vec<u8>> {
        if change.status == Status::Unmerged {
            return Ok(options
                .paint(
                    "1",
                    &format!("* Unmerged path {}", self.strip(change.path(), options)),
                )
                .into_bytes()
                .into_iter()
                .chain(*b"\n")
                .collect());
        }
        // A file that became a link: one patch removes, the other adds.
        if change.status == Status::TypeChanged {
            let mut out = Vec::new();
            for (old, new) in [(change.old.clone(), None), (None, change.new.clone())] {
                out.extend(Box::pin(self.patch(&Change::new(old, new), options)).await?);
            }
            return Ok(out);
        }
        if options.submodule_log
            && [&change.old, &change.new]
                .iter()
                .any(|s| s.as_ref().is_some_and(|s| s.mode == MODE_GITLINK))
        {
            bail!("a log or diff of a submodule is not supported, use --submodule=short");
        }
        let c = self.compare_sides(change, options).await?;
        let ids = (
            self.side_oid(&change.old, &c.old).await,
            self.side_oid(&change.new, &c.new).await,
        );
        let mode = |s: &Option<Side>| s.as_ref().map(|s| s.mode);
        let (old_mode, new_mode) = (mode(&change.old), mode(&change.new));
        let (mut before, mut after) = (&options.prefixes.0, &options.prefixes.1);
        if options.reverse {
            std::mem::swap(&mut before, &mut after);
        }
        let a = self.quote(&format!(
            "{before}{}",
            self.strip(change.old_path(), options)
        ));
        let b = self.quote(&format!("{after}{}", self.strip(change.path(), options)));
        let mut head: Vec<String> = vec![format!("diff --git {a} {b}")];
        match (old_mode, new_mode) {
            (None, Some(m)) => head.push(format!("new file mode {m:06o}")),
            (Some(m), None) => head.push(format!("deleted file mode {m:06o}")),
            (Some(x), Some(y)) if x != y => {
                head.push(format!("old mode {x:06o}"));
                head.push(format!("new mode {y:06o}"));
            }
            _ => {}
        }
        if matches!(change.status, Status::Renamed | Status::Copied) {
            let verb = if change.status == Status::Renamed {
                "rename"
            } else {
                "copy"
            };
            head.push(format!("similarity index {}%", change.score));
            head.push(format!(
                "{verb} from {}",
                self.quote(self.strip(change.old_path(), options))
            ));
            head.push(format!(
                "{verb} to {}",
                self.quote(self.strip(change.path(), options))
            ));
        }
        if ids.0 != ids.1 {
            let full = options.full_index || (c.binary && options.binary);
            let mut line = format!(
                "index {}..{}",
                self.hex(&ids.0, options, full).await?,
                self.hex(&ids.1, options, full).await?
            );
            if let (Some(x), Some(y)) = (old_mode, new_mode)
                && x == y
            {
                line.push_str(&format!(" {x:06o}"));
            }
            head.push(line);
        }
        // Nothing but whitespace that does not count.
        if c.old != c.new
            && !c.binary
            && c.edits.is_empty()
            && old_mode == new_mode
            && !matches!(change.status, Status::Renamed | Status::Copied)
        {
            return Ok(Vec::new());
        }
        if head.len() == 1 && ids.0 == ids.1 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        if options.no_deleted && change.new.is_none() {
            for line in &head {
                out.extend(options.paint("1", line).bytes());
                out.push(b'\n');
            }
            return Ok(out);
        }
        let emit_head = |out: &mut Vec<u8>, head: &[String]| {
            for line in head {
                let text = line.strip_suffix('\t').unwrap_or(line);
                out.extend(options.paint("1", text).bytes());
                out.extend_from_slice(if text.len() < line.len() {
                    b"\t\n"
                } else {
                    b"\n"
                });
            }
        };
        let name = |side: &Option<Side>, text: &str| match side {
            None => "/dev/null".to_string(),
            // A tab ends a name with spaces, for other patch programs.
            Some(_) if text.contains(' ') && !text.starts_with('"') => format!("{text}\t"),
            Some(_) => text.to_string(),
        };
        if c.binary {
            if c.old != c.new {
                emit_head(&mut out, &head);
                if options.binary {
                    out.extend(binary_patch(&c.old, &c.new));
                } else {
                    let x = change.old.as_ref().map_or("/dev/null", |_| &a);
                    let y = change.new.as_ref().map_or("/dev/null", |_| &b);
                    out.extend(format!("Binary files {x} and {y} differ\n").bytes());
                }
                return Ok(out);
            }
            emit_head(&mut out, &head);
            return Ok(out);
        }
        if !c.edits.is_empty() {
            head.push(format!("--- {}", name(&change.old, &a)));
            head.push(format!("+++ {}", name(&change.new, &b)));
        }
        emit_head(&mut out, &head);
        let finder = self.function_finder(change.path()).await?;
        let rule = match options.color {
            true => self.whitespace_rule(change.path()).await?,
            false => crate::ws::Rule::NONE,
        };
        if options.words.is_some() && options.word_regex.is_none() {
            let options = DiffOptions {
                word_regex: self.word_rule(change.path()).await?,
                ..options.clone()
            };
            write_hunks(&mut out, &c, &options, &finder, rule);
        } else {
            write_hunks(&mut out, &c, options, &finder, rule);
        }
        Ok(out)
    }

    /// What a word is in this file, when no option says so.
    async fn word_rule(&self, path: &str) -> Res<Option<String>> {
        if let Some(Attr::Value(driver)) = self.attrs_of(path).await?.get("diff") {
            let custom = self.config.get(&format!("diff.{driver}.wordregex"));
            if let Some(rule) = custom.or_else(|| known_words(driver)) {
                return Ok(Some(rule.to_string()));
            }
        }
        Ok(self.config.get("diff.wordregex").map(str::to_string))
    }

    /// How to find the line that names the function of a hunk.
    pub(crate) async fn function_finder(&self, path: &str) -> Res<Finder> {
        if let Some(Attr::Value(driver)) = self.attrs_of(path).await?.get("diff") {
            let custom = self
                .config
                .get(&format!("diff.{driver}.xfuncname"))
                .or_else(|| self.config.get(&format!("diff.{driver}.funcname")));
            if let Some(pattern) = custom {
                return Finder::new(pattern);
            }
            if let Some(pattern) = known_functions(driver) {
                return Finder::new(pattern);
            }
        }
        Ok(Finder::default())
    }
}

/// Our own patterns for the languages that git knows by name. They find what
/// a reader expects; the text after `@@` can differ from git's in odd code.
fn known_functions(driver: &str) -> Option<&'static str> {
    Some(match driver {
        "rust" => {
            r"^[ \t]*((pub(\([^)]+\))?[ \t]+)?((async|const|unsafe|extern([ \t]+\x22[^\x22]+\x22))[ \t]+)?(struct|enum|union|mod|trait|fn|impl|macro_rules!)[< \t]+[^;]*)$"
        }
        "dts" => "!;\n!=\n^[ \\t]*((/[ \\t]*\\{|&?[a-zA-Z_]).*)",
        "python" => r"^[ \t]*((class|(async[ \t]+)?def)[ \t].*)$",
        "golang" => r"^[ \t]*(func[ \t]*.*(\{[ \t]*)?)$",
        "ruby" => r"^[ \t]*((class|module|def)[ \t].*)$",
        "markdown" => r"^ {0,3}(#{1,6}[ \t].*)",
        "bash" => r"^[ \t]*((function[ \t]+)?[a-zA-Z_][a-zA-Z0-9_-]*[ \t]*\([ \t]*\).*)$",
        // A label is no function.
        "cpp" => "!^[ \\t]*[A-Za-z_][A-Za-z_0-9]*:[ \\t\\r]*($|/[/*])\n^((::[ \\t]*)?[A-Za-z_].*)$",
        "css" => r"^(([@:.#]|[a-zA-Z])[^;]*)$",
        "java" | "csharp" => {
            "!^[ \\t]*(catch|do|for|foreach|if|instanceof|new|return|switch|throw|using|while)\\b\n^[ \\t]*(((public|private|protected|internal|static|final|abstract|sealed|virtual|override|async|partial|unsafe)[ \\t]+)*(class|enum|interface|record|struct|namespace|@interface)[ \\t]+.*)$\n^[ \\t]*(([A-Za-z_<>&\\]\\[][?&<>.,A-Za-z_0-9]*[ \\t]+)+[A-Za-z_][A-Za-z_0-9]*[ \\t]*\\([^;]*)$"
        }
        "kotlin" => r"^[ \t]*(([a-z]+[ \t]+)*(fun|class|interface|object)[ \t]+.*)$",
        "php" => {
            r"^[ \t]*(((public|protected|private|static|abstract|final|readonly)[ \t]+)*(function|class|enum|interface|trait)\b.*)$"
        }
        "perl" => {
            "^(package .*)\n^((sub [[:alnum:]_':]+|BEGIN|END|INIT|CHECK|UNITCHECK|AUTOLOAD|DESTROY).*)$\n^(=head[0-9] .*)"
        }
        "html" => r"^[ \t]*(<[Hh][1-6]([ \t].*)?>.*)$",
        "tex" => r"^(\\((sub)*section|chapter|part)\*?\{.*)$",
        "elixir" => r"^[ \t]*((def(macro|module|impl|protocol|p)?|test)[ \t].*)$",
        "scheme" => {
            r"^[\t ]*(\(((define|def(struct|syntax|class|method|rules|record|proto|alias)?)[-*/ \t]|(library|module|struct|class)[*+ \t]).*)$"
        }
        "bibtex" => r"^(@[a-zA-Z]{1,}[ \t]*\{?[ \t]*[^ \t,=\\#}{~%]+,)",
        _ => return None,
    })
}

/// Our own rules, too: names, numbers and operators of a language are words.
fn known_words(driver: &str) -> Option<&'static str> {
    Some(match driver {
        "ada" | "bash" | "cpp" | "csharp" | "dts" | "elixir" | "fortran" | "golang" | "java"
        | "kotlin" | "matlab" | "objc" | "pascal" | "perl" | "php" | "python" | "ruby" | "rust" => {
            r"[A-Za-z_][A-Za-z0-9_]*|[0-9][0-9A-Za-z_.]*|<<=|>>=|<=>|\*\*|[-+*/%&|^!=<>:.]=|--|\+\+|<<|>>|&&|\|\||->|=>|::|\S"
        }
        "css" => r"-?[A-Za-z_][-A-Za-z0-9_]*|-?[0-9]+|#[0-9A-Fa-f]+|\S",
        "html" => r"[^<>= \t]+|\S",
        "tex" => r"\\[a-zA-Z@]+|\\.|[a-zA-Z0-9]+|\S",
        "bibtex" => r#"[={}"]|[^={}" \t]+"#,
        "scheme" => r"\|[^|]*\||[^\s()\[\]{}]+|\S",
        _ => return None,
    })
}

#[derive(Default)]
pub(crate) struct Finder(Option<Vec<(bool, regex::bytes::Regex)>>);

impl Finder {
    fn new(pattern: &str) -> Res<Self> {
        let mut out = Vec::new();
        for line in pattern.split('\n').filter(|l| !l.is_empty()) {
            let (not, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            let regex = regex::bytes::Regex::new(line).map_err(|_| {
                crate::error::fatal!("Invalid regexp to look for hunk header: {line}")
            })?;
            out.push((not, regex));
        }
        Ok(Self(Some(out)))
    }

    /// The text to show when this line starts a function.
    pub(crate) fn find<'a>(&self, line: &'a [u8]) -> Option<&'a [u8]> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let text = match &self.0 {
            None => {
                let first = *line.first()?;
                if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
                    return None;
                }
                &line[..line.len().min(80)]
            }
            Some(rules) => {
                let (not, regex) = rules.iter().find(|(_, r)| r.is_match(line))?;
                if *not {
                    return None;
                }
                let found = regex.captures(line)?;
                let part = found.get(1).or(found.get(0))?.as_bytes();
                &part[..part.len().min(80)]
            }
        };
        let end = text.iter().rposition(|b| !b.is_ascii_whitespace())? + 1;
        Some(&text[..end])
    }
}

/// Print the directories below `base`, and tell how much changed there.
fn gather(
    files: &mut std::iter::Peekable<std::slice::Iter<'_, (String, usize)>>,
    base: &str,
    total: usize,
    options: &DiffOptions,
    out: &mut String,
) -> usize {
    let (mut sum, mut sources) = (0, 0);
    while let Some((name, weight)) = files.peek()
        && let Some(rest) = name.strip_prefix(base)
    {
        match rest.find('/') {
            Some(slash) => {
                let below = &name[..base.len() + slash + 1];
                sum += gather(files, below, total, options, out);
                sources += 1;
            }
            None => {
                sum += weight;
                sources += 2;
                files.next();
            }
        }
    }
    // A directory with nothing but one other in it says nothing.
    if !base.is_empty() && sources != 1 && sum > 0 {
        let permille = (sum as u128 * 1000 / total as u128) as usize;
        if permille >= options.dirstat.permille {
            let (whole, tenth) = (permille / 10, permille % 10);
            out.push_str(&format!(
                "{}{whole:4}.{tenth}% {base}\n",
                options.line_prefix
            ));
            if !options.dirstat.cumulative {
                return 0;
            }
        }
    }
    sum
}

fn prefixed(patch: &[u8], prefix: &str) -> Vec<u8> {
    if prefix.is_empty() {
        return patch.to_vec();
    }
    let mut out = Vec::new();
    for line in split_lines(patch) {
        out.extend(prefix.bytes());
        out.extend_from_slice(line);
    }
    out
}

/// Edits that share a hunk, with the lines around them.
struct Hunk<'a> {
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
    edits: &'a [Edit],
}

/// Where the hunk ends that starts with `edits[start]`. Edits that are
/// `ignored` show only beside others.
fn reach(edits: &[Edit], ignored: &[bool], start: usize, context: usize, far: usize) -> usize {
    let mut last = start;
    // New lines of ignored edits since the last one that belongs to the hunk.
    let mut lines = 0;
    for n in start + 1..edits.len() {
        let gap = edits[n].old.start - edits[n - 1].old.end;
        if gap > far {
            break;
        }
        let belongs = if gap < context {
            !ignored[n] || last == n - 1
        } else {
            if last != n - 1 && edits[n].old.start + lines - edits[last].old.end > far {
                break;
            }
            !ignored[n]
        };
        if belongs {
            last = n;
            lines = 0;
        } else {
            lines += edits[n].new.len();
        }
    }
    last + 1
}

fn hunks<'a>(
    edits: &'a [Edit],
    ignored: &[bool],
    old: &[&[u8]],
    new: &[&[u8]],
    options: &DiffOptions,
    finder: &Finder,
) -> Vec<Hunk<'a>> {
    let context = options.context;
    let mut out: Vec<Hunk> = Vec::new();
    let mut start = 0;
    let far = context.saturating_mul(2).saturating_add(options.between);
    while start < edits.len() {
        // Ignored ones at the start show only close to one that counts.
        let mut n = start;
        while ignored.get(n) == Some(&true) {
            let near = edits
                .get(n + 1)
                .is_some_and(|next| next.old.start - edits[n].old.end < context);
            n += 1;
            if !near {
                start = n;
            }
        }
        if start == edits.len() {
            break;
        }
        let end = reach(edits, ignored, start, context, far);
        let (first, last) = (&edits[start], &edits[end - 1]);
        let mut before = context.min(first.old.start).min(first.new.start);
        let mut after = context
            .min(old.len() - last.old.end)
            .min(new.len() - last.new.end);
        if options.function_context {
            // Back to the start of the function, on to the next one.
            let mut at = first.old.start.min(old.len().saturating_sub(1));
            while at > 0 && finder.find(old[at]).is_none() {
                at -= 1;
            }
            before = before
                .max(first.old.start.saturating_sub(at))
                .min(first.new.start);
            let mut at = last.old.end;
            while at < old.len() && finder.find(old[at]).is_none() {
                at += 1;
            }
            while at > last.old.end && old[at - 1].iter().all(|b| b.is_ascii_whitespace()) {
                at -= 1;
            }
            after = after.max(at - last.old.end).min(new.len() - last.new.end);
        }
        let hunk = Hunk {
            old: first.old.start - before..last.old.end + after,
            new: first.new.start - before..last.new.end + after,
            edits: &edits[start..end],
        };
        match out.last_mut() {
            Some(prev) if options.function_context && prev.old.end >= hunk.old.start => {
                let from = edits.iter().position(|e| *e == prev.edits[0]).unwrap_or(0);
                prev.edits = &edits[from..end];
                prev.old.end = hunk.old.end;
                prev.new.end = hunk.new.end;
            }
            _ => out.push(hunk),
        }
        start = end;
    }
    out
}

fn range_text(range: &std::ops::Range<usize>) -> String {
    let start = if range.is_empty() {
        range.start
    } else {
        range.start + 1
    };
    if range.len() == 1 {
        start.to_string()
    } else {
        format!("{start},{}", range.len())
    }
}

fn write_hunks(
    out: &mut Vec<u8>,
    c: &Compared,
    options: &DiffOptions,
    finder: &Finder,
    rule: crate::ws::Rule,
) {
    let mut edits: Vec<(Edit, bool)> = c
        .edits
        .iter()
        .map(|e| (e.clone(), false))
        .chain(c.ignored.iter().map(|e| (e.clone(), true)))
        .collect();
    edits.sort_by_key(|e| (e.0.old.start, e.0.new.start));
    let (edits, ignored): (Vec<Edit>, Vec<bool>) = edits.into_iter().unzip();
    let (old, new) = (split_lines(&c.old), split_lines(&c.new));
    let mut searched = 0;
    let mut function: Option<&[u8]> = None;
    for hunk in hunks(&edits, &ignored, &old, &new, options, finder) {
        // The nearest one above the hunk; keep the last when there is none.
        for line in old[searched..hunk.old.start].iter().rev() {
            if let Some(text) = finder.find(line) {
                function = Some(text);
                break;
            }
        }
        searched = hunk.old.start;
        let head = format!(
            "@@ -{} +{} @@",
            range_text(&hunk.old),
            range_text(&hunk.new)
        );
        out.extend(options.paint("36", &head).bytes());
        if let Some(text) = function {
            out.push(b' ');
            if options.color {
                out.extend(b"\x1b[m");
            }
            out.extend_from_slice(text);
            if options.color {
                out.extend(b"\x1b[m");
            }
        }
        out.push(b'\n');
        if options.words.is_some() {
            word_hunk(out, &hunk, &old, &new, options);
            continue;
        }
        let mut at = hunk.old.start;
        for edit in hunk.edits {
            for line in &old[at..edit.old.start] {
                put_line(out, b' ', line, options, rule);
            }
            for line in &old[edit.old.clone()] {
                put_line(out, b'-', line, options, rule);
            }
            for line in &new[edit.new.clone()] {
                put_line(out, b'+', line, options, rule);
            }
            at = edit.old.end;
        }
        // Context is taken from the new side, which differs when whitespace
        // is ignored.
        let last = hunk.edits.last().map_or(hunk.new.start, |e| e.new.end);
        for line in &new[last..hunk.new.end] {
            put_line(out, b' ', line, options, rule);
        }
    }
}

pub(crate) fn put_line(
    out: &mut Vec<u8>,
    sign: u8,
    line: &[u8],
    options: &DiffOptions,
    rule: crate::ws::Rule,
) {
    let text = line.strip_suffix(b"\n");
    let body = text.unwrap_or(line);
    // Context has no color of its own, but it is reset all the same.
    let (at, set): (usize, &[u8]) = match sign {
        b'+' => (0, b"\x1b[32m"),
        b'-' => (1, b"\x1b[31m"),
        _ => (2, b""),
    };
    if !options.color {
        out.push(options.signs[at]);
        out.extend_from_slice(body);
    } else if options.mark_spaces[at] {
        out.extend_from_slice(set);
        out.push(options.signs[at]);
        out.extend(b"\x1b[m");
        rule.paint(body, set, out);
    } else {
        out.extend_from_slice(set);
        out.push(options.signs[at]);
        out.extend_from_slice(body);
        out.extend(b"\x1b[m");
    }
    out.push(b'\n');
    if text.is_none() {
        out.extend(b"\\ No newline at end of file");
        out.extend_from_slice(if options.color { b"\x1b[m\n" } else { b"\n" });
    }
}

// ---- words ----

fn word_hunk(
    out: &mut Vec<u8>,
    hunk: &Hunk<'_>,
    old: &[&[u8]],
    new: &[&[u8]],
    options: &DiffOptions,
) {
    let mode = options.words.unwrap_or(WordMode::Plain);
    let context = |out: &mut Vec<u8>, line: &[u8]| {
        if mode == WordMode::Porcelain {
            out.push(b' ');
        }
        let body = line.strip_suffix(b"\n").unwrap_or(line);
        out.extend_from_slice(body);
        if options.color && !body.is_empty() && mode != WordMode::Porcelain && line.ends_with(b"\n")
        {
            out.extend(b"\x1b[m");
        }
        out.push(b'\n');
        if mode == WordMode::Porcelain {
            out.extend(b"~\n");
        }
    };
    let mut at = hunk.new.start;
    for edit in hunk.edits {
        for line in &new[at..edit.new.start] {
            context(out, line);
        }
        let a = old[edit.old.clone()].concat();
        let b = new[edit.new.clone()].concat();
        word_change(out, &a, &b, mode, options);
        // The last line of a file may have no end of its own.
        if !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        if mode == WordMode::Porcelain && !out.ends_with(b"~\n") {
            out.extend(b"~\n");
        }
        at = edit.new.end;
    }
    for line in &new[at..hunk.new.end] {
        context(out, line);
    }
}

fn words(text: &[u8], regex: Option<&regex::bytes::Regex>) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    if let Some(regex) = regex {
        for found in regex.find_iter(text) {
            if !found.is_empty() {
                let len = found
                    .as_bytes()
                    .iter()
                    .position(|b| *b == b'\n')
                    .unwrap_or(found.len());
                out.push(found.start()..found.start() + len);
            }
        }
        return out;
    }
    let mut start = None;
    for (n, b) in text.iter().enumerate() {
        match (b.is_ascii_whitespace(), start) {
            (true, Some(s)) => {
                out.push(s..n);
                start = None;
            }
            (false, None) => start = Some(n),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(s..text.len());
    }
    out
}

fn word_change(out: &mut Vec<u8>, old: &[u8], new: &[u8], mode: WordMode, options: &DiffOptions) {
    let regex = options.word_regex.as_deref().and_then(|r| {
        regex::bytes::RegexBuilder::new(r)
            .multi_line(true)
            .build()
            .ok()
    });
    let mut piece = |text: &[u8], sign: u8| {
        for part in text.split_inclusive(|b| *b == b'\n') {
            let line = part.strip_suffix(b"\n");
            let body = line.unwrap_or(part);
            if !body.is_empty() {
                let (color, open, close): (&str, &[u8], &[u8]) = match sign {
                    b'-' => ("31", b"[-", b"-]"),
                    b'+' => ("32", b"{+", b"+}"),
                    _ => ("", b"", b""),
                };
                if mode == WordMode::Porcelain {
                    out.push(sign);
                    out.extend_from_slice(body);
                    out.push(b'\n');
                } else {
                    let colored = options.color && !color.is_empty();
                    if colored {
                        out.extend(format!("\x1b[{color}m").bytes());
                    }
                    if mode == WordMode::Plain {
                        out.extend_from_slice(open);
                    }
                    out.extend_from_slice(body);
                    if mode == WordMode::Plain {
                        out.extend_from_slice(close);
                    }
                    if colored {
                        out.extend(b"\x1b[m");
                    }
                }
            }
            if line.is_some() {
                out.extend_from_slice(if mode == WordMode::Porcelain {
                    b"~\n"
                } else {
                    b"\n"
                });
            }
        }
    };
    if new.is_empty() {
        piece(old, b'-');
        return;
    }
    let (a, b) = (words(old, regex.as_ref()), words(new, regex.as_ref()));
    let at = |text: &'static [u8]| text;
    let _ = at;
    let list = |text: &'_ [u8], w: &[std::ops::Range<usize>]| -> Vec<Vec<u8>> {
        w.iter().map(|r| text[r.clone()].to_vec()).collect()
    };
    let (la, lb) = (list(old, &a), list(new, &b));
    let edits = line_edits(
        &la.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        &lb.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        LineOptions {
            indent_heuristic: false,
            ..options.lines
        },
    );
    let mut done = 0;
    for edit in edits {
        let span = |w: &[std::ops::Range<usize>], r: &std::ops::Range<usize>| match r.is_empty() {
            true => {
                let at = if r.start > 0 { w[r.start - 1].end } else { 0 };
                at..at
            }
            false => w[r.start].start..w[r.end - 1].end,
        };
        let (from, to) = (span(&a, &edit.old), span(&b, &edit.new));
        piece(&new[done..to.start], b' ');
        piece(&old[from], b'-');
        piece(&new[to.clone()], b'+');
        done = to.end;
    }
    piece(&new[done..], b' ');
}

// ---- statistics ----

/// `dir/{old => new}/file`
fn rename_name(old: &str, new: &str, quote: impl Fn(&str) -> String) -> String {
    if quote(old) != old || quote(new) != new {
        return format!("{} => {}", quote(old), quote(new));
    }
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = 0;
    for n in 0..a.len().min(b.len()) {
        if a[n] != b[n] {
            break;
        }
        if a[n] == b'/' {
            start = n + 1;
        }
    }
    let mut end = 0;
    // The end may share the slash that ends the start.
    let floor = start.saturating_sub(1);
    let mut n = 1;
    while a.len() >= n
        && b.len() >= n
        && a.len() - n >= floor
        && b.len() - n >= floor
        && a[a.len() - n] == b[b.len() - n]
    {
        if a[a.len() - n] == b'/' {
            end = n;
        }
        if a.len() == n || b.len() == n {
            break;
        }
        n += 1;
    }
    let mid_a = a.len().saturating_sub(end).max(start);
    let mid_b = b.len().saturating_sub(end).max(start);
    if start + end == 0 {
        return format!("{old} => {new}");
    }
    format!(
        "{}{{{} => {}}}{}",
        &old[..start],
        &old[start..mid_a],
        &new[start..mid_b],
        &old[a.len() - end..]
    )
}

fn scale(value: usize, width: usize, max: usize) -> usize {
    if value == 0 {
        0
    } else {
        1 + value * (width - 1) / max
    }
}

fn render_stat(stats: &[Stat], options: &DiffOptions) -> String {
    let shown: Vec<&Stat> = stats.iter().filter(|s| s.changed || s.unmerged).collect();
    let count = options.stat_count.unwrap_or(shown.len()).min(shown.len());
    let list = &shown[..count];
    if list.is_empty() {
        return String::new();
    }
    let chars = |s: &str| s.chars().count();
    let max_name = list
        .iter()
        .map(|s| chars(&s.name) + s.note.len())
        .max()
        .unwrap_or(0);
    let max_change = list
        .iter()
        .filter(|s| !s.binary && !s.unmerged)
        .map(|s| s.added + s.deleted)
        .max()
        .unwrap_or(0);
    let bin_width = list
        .iter()
        .filter(|s| s.binary)
        .map(|s| 14 + s.added.to_string().len() + s.deleted.to_string().len())
        .max()
        .unwrap_or(0);
    let mut number_width = max_change.to_string().len();
    if bin_width > 0 {
        number_width = number_width.max(3);
    }
    let mut width = options
        .stat_width
        .saturating_sub(chars(&options.line_prefix));
    width = width.max(16 + 6 + number_width);
    let mut graph = if max_change + 4 > bin_width {
        max_change
    } else {
        bin_width - 4
    };
    if let Some(limit) = options.stat_graph_width.filter(|l| *l > 0) {
        graph = graph.min(limit);
    }
    let mut name_width = match options.stat_name_width {
        Some(limit) if limit > 0 && limit < max_name => limit,
        _ => max_name,
    };
    if name_width + number_width + 6 + graph > width {
        let wanted = (width * 3 / 8).saturating_sub(number_width + 6).max(6);
        graph = graph.min(wanted);
        if name_width > width - number_width - 6 - graph {
            name_width = width - number_width - 6 - graph;
        } else {
            graph = width - number_width - 6 - name_width;
        }
    }
    let mut out = String::new();
    for stat in list {
        let mut name = format!("{}{}", stat.name, stat.note);
        let mut lead = "";
        let len = chars(&name);
        if len > name_width {
            lead = "...";
            let room = name_width.saturating_sub(3);
            name = name.chars().skip(len - room).collect();
            if let Some(slash) = name.find('/') {
                name = name[slash..].to_string();
            }
        }
        let pad = name_width.saturating_sub(chars(&name) + lead.len());
        let label = format!("{} {lead}{name}{}", options.line_prefix, " ".repeat(pad));
        if stat.unmerged {
            out.push_str(&format!("{label} | {:>number_width$}\n", "Unmerged"));
            continue;
        }
        if stat.binary {
            out.push_str(&format!("{label} | {:>number_width$}", "Bin"));
            if stat.added + stat.deleted > 0 {
                out.push_str(&format!(
                    " {} -> {} bytes",
                    options.paint("31", &stat.deleted.to_string()),
                    options.paint("32", &stat.added.to_string())
                ));
            }
            out.push('\n');
            continue;
        }
        let (mut add, mut del) = (stat.added, stat.deleted);
        let total = add + del;
        if graph <= max_change {
            let mut wide = scale(total, graph, max_change);
            if wide < 2 && add > 0 && del > 0 {
                wide = 2;
            }
            if add < del {
                add = scale(add, graph, max_change);
                del = wide - add;
            } else {
                del = scale(del, graph, max_change);
                add = wide - del;
            }
        }
        out.push_str(&format!("{label} | {total:>number_width$}"));
        if total > 0 {
            out.push(' ');
        }
        out.push_str(&options.paint("32", &"+".repeat(add)));
        out.push_str(&options.paint("31", &"-".repeat(del)));
        out.push('\n');
    }
    if count < shown.len() {
        out.push_str(&format!("{} ...\n", options.line_prefix));
    }
    out
}

pub(crate) fn short_stat(stats: &[Stat], prefix: &str) -> String {
    let files = stats.iter().filter(|s| s.changed && !s.unmerged).count();
    if stats.is_empty() {
        return String::new();
    }
    let sum = |f: fn(&Stat) -> usize| {
        stats
            .iter()
            .filter(|s| !s.binary && !s.unmerged)
            .map(f)
            .sum::<usize>()
    };
    let (add, del) = (sum(|s| s.added), sum(|s| s.deleted));
    if files == 0 {
        return format!("{prefix} 0 files changed\n");
    }
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let mut out = format!("{prefix} {files} file{} changed", s(files));
    if add > 0 || del == 0 {
        out.push_str(&format!(", {add} insertion{}(+)", s(add)));
    }
    if del > 0 || add == 0 {
        out.push_str(&format!(", {del} deletion{}(-)", s(del)));
    }
    out.push('\n');
    out
}

/// Statistics line for a list of changes, as after a commit or a merge.
pub(crate) async fn stat_text(
    repo: &Repo,
    changes: &[Change],
    options: &DiffOptions,
    full: bool,
) -> Res<String> {
    let mut stats = Vec::new();
    for change in changes {
        stats.push(repo.stat_of(change, options).await?);
    }
    let mut out = if full {
        render_stat(&stats, options)
    } else {
        String::new()
    };
    out.push_str(&short_stat(&stats, ""));
    for change in changes {
        out.push_str(&repo.summary_line(change, options));
    }
    Ok(out)
}

// ---- binary patches ----

const BASE85: &[u8; 85] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";

fn binary_patch(old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut out = b"GIT binary patch\n".to_vec();
    for content in [new, old] {
        out.extend(format!("literal {}\n", content.len()).bytes());
        for line in crate::odb::deflate_fast(content).chunks(52) {
            let len = line.len() as u8;
            out.push(if len <= 26 {
                b'A' + len - 1
            } else {
                b'a' + len - 27
            });
            for four in line.chunks(4) {
                let mut word = [0; 4];
                word[..four.len()].copy_from_slice(four);
                let mut value = u32::from_be_bytes(word);
                let mut digits = [0; 5];
                for d in digits.iter_mut().rev() {
                    *d = BASE85[(value % 85) as usize];
                    value /= 85;
                }
                out.extend(digits);
            }
            out.push(b'\n');
        }
        out.push(b'\n');
    }
    out
}

/// One line of a binary patch.
pub(crate) fn decode85(line: &[u8]) -> Option<Vec<u8>> {
    let len = match line.first()? {
        c @ b'A'..=b'Z' => (c - b'A' + 1) as usize,
        c @ b'a'..=b'z' => (c - b'a' + 27) as usize,
        _ => return None,
    };
    let mut out = Vec::new();
    for five in line[1..].chunks(5) {
        if five.len() != 5 {
            return None;
        }
        let mut value: u32 = 0;
        for c in five {
            let digit = BASE85.iter().position(|b| b == c)? as u32;
            value = value.checked_mul(85)?.checked_add(digit)?;
        }
        out.extend(value.to_be_bytes());
    }
    (out.len() >= len && out.len() < len + 4).then(|| {
        out.truncate(len);
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_renames() {
        let r = |a, b| rename_name(a, b, str::to_string);
        assert_eq!(r("a", "b"), "a => b");
        assert_eq!(r("d/a", "d/b"), "d/{a => b}");
        assert_eq!(r("d/x/a", "d/y/a"), "d/{x => y}/a");
        assert_eq!(r("a/b/c", "a/c"), "a/{b => }/c");
        assert_eq!(r("a/c", "a/b/c"), "a/{ => b}/c");
        assert_eq!(r("x/f", "y/f"), "{x => y}/f");
    }

    #[test]
    fn base85() {
        for n in [1usize, 3, 4, 26, 27, 52] {
            let data: Vec<u8> = (0..n).map(|i| (i * 37) as u8).collect();
            let raw = crate::odb::deflate_fast(&data);
            let text = binary_patch(b"", &data);
            let lines: Vec<&[u8]> = text
                .split(|b| *b == b'\n')
                .skip(2)
                .take_while(|l| !l.is_empty())
                .collect();
            let back: Vec<u8> = lines.iter().flat_map(|l| decode85(l).unwrap()).collect();
            assert_eq!(back, raw);
        }
        assert!(decode85(b"").is_none());
        assert!(decode85(b"A~~~~~").is_none());
        assert!(decode85(b"Aabc").is_none());
    }
}
