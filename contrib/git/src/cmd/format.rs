//! `format-patch`: commits as mails that `am` turns into commits again.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use bashkit::vfs_join;

use super::revargs::{REV_OPTIONS, Rev, RevArgs, Role};
use crate::args::{Parsed, Unknown, parse};
use crate::error::{Res, bail};
use crate::hash::Oid;
use crate::object::{Commit, Ident};
use crate::patch::{DIFF_OPTIONS, DiffOptions, stat_text};
use crate::pathspec::Pathspec;
use crate::pretty::{Mailmap, Style, wrap_text};
use crate::repo::Repo;

static SPEC: LazyLock<String> = LazyLock::new(|| {
    format!(
        "n|numbered! N|no-numbered! s|signoff stdout cover-letter commit-list-format= numbered-files suffix= start-number= \
         v|reroll-count= filename-max-length= rfc? cover-from-description= description-file= subject-prefix=! \
         o|output-directory=! k|keep-subject! no-binary! zero-commit ignore-if-in-upstream p|no-stat! add-header= to= cc= \
         from? in-reply-to= attach? inline?! thread? signature= base= signature-file= q|quiet progress interdiff= range-diff= \
         range-diff-notes= creation-factor= force-in-body-from encode-email-headers root! {} {DIFF_OPTIONS} {}",
        super::log::LOG_OPTIONS
            .replace("n|max-count=", "max-count=")
            .replace("root! ", ""),
        REV_OPTIONS,
    )
});

const LEADER: &str = "------------";

// ---- mail headers ----

/// Bytes on the last line so far.
fn column(out: &str) -> usize {
    out.len() - out.rfind('\n').map_or(0, |at| at + 1)
}

fn needs_encoding(text: &str) -> bool {
    !text.is_ascii() || text.contains('\n') || text.contains("=?")
}

/// `=?UTF-8?q?J=C3=B8rg?=`, in pieces of at most 76 letters.
fn encode_words(out: &mut String, text: &str, address: bool) {
    const START: &str = "=?UTF-8?q?";
    let mut used = column(out) + START.len();
    out.push_str(START);
    for c in text.chars() {
        let plain = c.is_ascii_graphic()
            && !matches!(c, '=' | '?' | '_')
            && (!address || c.is_ascii_alphanumeric() || matches!(c, '!' | '*' | '+' | '-' | '/'));
        let len = if plain { 1 } else { 3 * c.len_utf8() };
        if used + len + 2 > 76 {
            out.push_str("?=\n ");
            out.push_str(START);
            used = START.len() + 1;
        }
        if plain {
            out.push(c);
        } else {
            let mut buf = [0; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("={b:02X}"));
            }
        }
        used += len;
    }
    out.push_str("?=");
}

/// Add words, and go on in a new line, set in by a blank, where they reach
/// further than 78 columns.
fn fold(out: &mut String, text: &str) {
    let mut col = column(out);
    let mut rest = text;
    let mut first = true;
    while !rest.is_empty() {
        let blanks = rest.len() - rest.trim_start_matches(' ').len();
        let word = rest[blanks..].find(' ').map_or(rest.len(), |n| blanks + n);
        let len = crate::pretty::width(&rest[..word]);
        if !first && blanks > 0 && col + len > 78 {
            out.push_str("\n ");
            out.push_str(&rest[blanks..word]);
            col = 1 + len - blanks;
        } else {
            out.push_str(&rest[..word]);
            col += len;
        }
        first = false;
        rest = &rest[word..];
    }
}

fn add_person(out: &mut String, who: &Ident, encode: bool) {
    out.push_str("From: ");
    let mut limit = 78;
    if encode && needs_encoding(&who.name) {
        encode_words(out, &who.name, true);
        limit = 76;
    } else if who.name.contains(|c| "()<>[]:;@,.\"\\".contains(c)) {
        let quoted = who.name.replace('\\', "\\\\").replace('"', "\\\"");
        fold(out, &format!("\"{quoted}\""));
    } else {
        fold(out, &who.name);
    }
    if column(out) + who.email.len() + 3 > limit {
        out.push('\n');
    }
    out.push_str(&format!(" <{}>\n", who.email));
}

/// What goes into the head of a mail besides the commit.
#[derive(Default)]
pub(crate) struct Envelope {
    /// `PATCH 1/2`
    pub(crate) tag: String,
    pub(crate) from: Option<Ident>,
    pub(crate) force_from: bool,
    pub(crate) plain_headers: bool,
    pub(crate) keep_subject: bool,
    pub(crate) zero: bool,
    pub(crate) message_id: Option<String>,
    pub(crate) refs: Vec<String>,
    pub(crate) extra: String,
    pub(crate) boundary: Option<String>,
    pub(crate) eight_bit: bool,
    pub(crate) mboxrd: bool,
}

impl Envelope {
    fn start(&self, oid: &Oid) -> String {
        let oid = if self.zero { Oid::ZERO } else { *oid };
        let mut out = format!("From {oid} Mon Sep 17 00:00:00 2001\n");
        if let Some(id) = &self.message_id {
            out.push_str(&format!("Message-ID: <{id}>\n"));
        }
        if let Some(last) = self.refs.last() {
            out.push_str(&format!(
                "In-Reply-To: <{last}>\nReferences: <{}>\n",
                self.refs.join(">\n\t<")
            ));
        }
        out
    }

    fn subject(&self, out: &mut String, title: &str, eight_bit: bool) {
        out.push_str("Subject: ");
        if !self.tag.is_empty() {
            out.push_str(&format!("[{}] ", self.tag));
        }
        if !self.plain_headers && needs_encoding(title) {
            encode_words(out, title, false);
        } else {
            fold(out, title);
        }
        out.push('\n');
        if eight_bit {
            out.push_str("MIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n");
        }
        out.push_str(&self.extra);
    }

    /// The mail up to the end of the message.
    pub(crate) fn write(&self, repo: &Repo, oid: &Oid, commit: &Commit) -> String {
        let mut out = self.start(oid);
        let mut inner = String::new();
        let author = &commit.author;
        let mut who = author;
        if let Some(from) = &self.from
            && (self.force_from || from.name != author.name || from.email != author.email)
        {
            inner = format!("From: {}\n", author.person());
            who = from;
        }
        add_person(&mut out, who, !self.plain_headers);
        let rfc = crate::date::Format {
            style: crate::date::Style::Rfc,
            local: false,
        };
        out.push_str(&format!(
            "Date: {}\n",
            rfc.show(repo, author.time, author.zone)
        ));
        let text = commit.message.trim_start_matches('\n');
        let title = if self.keep_subject {
            text.lines()
                .take_while(|l| !l.trim().is_empty())
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            commit.subject()
        };
        let eight_bit = self.boundary.is_none()
            && (self.eight_bit || !commit.message.is_ascii() || !inner.is_ascii());
        self.subject(&mut out, &title, eight_bit);
        out.push('\n');
        if !inner.is_empty() {
            out.push_str(&inner);
            out.push('\n');
        }
        let start = out.len();
        for line in commit.body().trim_start_matches('\n').lines() {
            let line = line.trim_end();
            if self.mboxrd && line.trim_start_matches('>').starts_with("From ") {
                out.push('>');
            }
            out.push_str(line);
            out.push('\n');
        }
        out.truncate(out.trim_end().len());
        out.push('\n');
        if out.len() <= start {
            out.push('\n');
        }
        out
    }
}

// ---- the command ----

#[derive(Clone, Copy, PartialEq)]
enum Thread {
    Off,
    Shallow,
    Deep,
}

struct Bases {
    base: Oid,
    patches: Vec<Oid>,
}

struct Job<'a> {
    repo: &'a Repo,
    given: &'a Parsed,
    options: DiffOptions,
    envelope: Envelope,
    prefix: String,
    suffix: String,
    /// `None` for standard output.
    dir: Option<String>,
    reroll: Option<String>,
    longest: usize,
    total: Option<usize>,
    signature: String,
    bases: Option<Bases>,
    signoff: Option<Ident>,
    inline: bool,
    notes: Vec<(String, Oid)>,
}

fn clean_id(text: &str) -> Res<String> {
    let out = text.trim_start_matches(|c: char| c.is_whitespace() || c == '<');
    let out = out.trim_end_matches(|c: char| c.is_whitespace() || c == '>');
    if out.is_empty() {
        bail!("insane in-reply-to: {text}");
    }
    Ok(out.to_string())
}

/// `Name <mail>` as `--from` takes it.
fn ident(text: &str) -> Res<Ident> {
    if !text.contains('<') || !text.contains('>') {
        bail!("invalid ident line: {text}");
    }
    Ok(Ident::parse(&format!("{} 0 +0000", text.trim())))
}

/// `To: a,\n    b\n`
fn address_list(name: &str, list: &[String]) -> String {
    if list.is_empty() {
        String::new()
    } else {
        format!("{name}: {}\n", list.join(",\n    "))
    }
}

/// Values of the configuration, unless `--no-<name>` came, and of the option.
fn both(repo: &Repo, given: &Parsed, key: &str, name: &str) -> Vec<String> {
    let no = format!("no-{name}");
    let mut out: Vec<String> = Vec::new();
    if !given.given.iter().any(|(n, _)| *n == no) {
        out.extend(
            repo.config
                .all(key)
                .map(|v| v.trim_end_matches('\n').to_string()),
        );
    }
    out.extend(
        given
            .values(name)
            .into_iter()
            .map(|v| v.trim_end_matches('\n').to_string()),
    );
    out
}

impl Job<'_> {
    fn file_name(&self, number: usize, title: &str) -> String {
        if self.given.has("numbered-files") {
            return number.to_string();
        }
        let mut out = String::new();
        if let Some(n) = &self.reroll {
            out.push_str(&format!("{}-", crate::pretty::file_name(&format!("v{n}"))));
        }
        out.push_str(&format!("{number:04}-{title}"));
        let limit = self.longest.saturating_sub(self.suffix.len() + 1);
        if out.len() > limit {
            out.truncate(
                (0..=limit)
                    .rev()
                    .find(|n| out.is_char_boundary(*n))
                    .unwrap_or(0),
            );
        }
        out + &self.suffix
    }

    fn tag(&self, number: usize) -> String {
        match self.total {
            Some(total) => {
                let width = total.to_string().len();
                let gap = if self.prefix.is_empty() { "" } else { " " };
                format!("{}{gap}{number:0width$}/{total}", self.prefix)
            }
            None => self.prefix.clone(),
        }
    }

    /// Give a mail to its file, or to standard output.
    async fn put(&self, name: &str, mail: &[u8]) -> Res<()> {
        let host = &self.repo.host;
        let Some(dir) = &self.dir else {
            return host.out(mail).await;
        };
        let path = if dir.is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", dir.trim_end_matches('/'))
        };
        if !self.given.has("quiet") {
            host.out(format!("{path}\n")).await?;
        }
        host.write(&host.resolve(&path), mail).await
    }

    fn end(&mut self, out: &mut Vec<u8>, with_signature: bool) {
        if let Some(bases) = self.bases.take() {
            out.extend(format!("\nbase-commit: {}\n", bases.base).bytes());
            for id in &bases.patches {
                out.extend(format!("prerequisite-patch-id: {id}\n").bytes());
            }
        }
        if with_signature && !self.signature.is_empty() {
            let end = if self.signature.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            out.extend(format!("-- \n{}{end}", self.signature).bytes());
        }
    }

    fn new_id(&mut self, base: &str) {
        let who = self.repo.log_identity();
        self.envelope.message_id =
            Some(format!("{base}.{}.git.{}", self.repo.host.now(), who.email));
    }

    async fn cover(
        &mut self,
        list: &[(Oid, Commit)],
        origin: Option<Oid>,
        format: &str,
        branch: Option<&str>,
    ) -> Res<()> {
        let repo = self.repo;
        let (head, _) = &list[0];
        let mut out = self.envelope.start(head);
        let committer = repo.ident("committer")?;
        // An address from `--from` has no date of its own.
        let who = self.envelope.from.clone().unwrap_or(committer);
        add_person(&mut out, &who, !self.envelope.plain_headers);
        let rfc = crate::date::Format {
            style: crate::date::Style::Rfc,
            local: false,
        };
        out.push_str(&format!("Date: {}\n", rfc.show(repo, who.time, who.zone)));
        let eight_bit = list.iter().any(|(_, c)| {
            !c.message.is_ascii() || !c.author.name.is_ascii() || !c.committer.name.is_ascii()
        });
        let mode = self
            .given
            .value("cover-from-description")
            .or(repo.config.get("format.coverfromdescription"))
            .unwrap_or("default");
        if !["default", "none", "message", "subject", "auto"].contains(&mode) {
            bail!("{mode}: invalid cover from description mode");
        }
        let description = match self.given.value("description-file") {
            _ if mode == "none" => String::new(),
            Some(path) => String::from_utf8_lossy(&repo.host.read(&repo.host.resolve(path)).await?)
                .into_owned(),
            None => branch
                .and_then(|b| repo.config.get(&format!("branch.{b}.description")))
                .unwrap_or("")
                .to_string(),
        };
        let mut subject = "*** SUBJECT HERE ***".to_string();
        let mut body = "*** BLURB HERE ***".to_string();
        if !description.is_empty() {
            let title = crate::object::subject(&description);
            let as_title = mode == "subject" || mode == "auto" && title.len() <= 100;
            (subject, body) = if as_title {
                (title, crate::object::body(&description).to_string())
            } else {
                (subject, description)
            };
        }
        self.envelope.subject(&mut out, &subject, eight_bit);
        out.push('\n');
        for line in body.trim().lines() {
            out.push_str(&format!("{}\n", line.trim_end()));
        }
        out.push('\n');
        let format = match format {
            "modern" => "%w(72)[%(count)/%(total)] %s",
            f => f.strip_prefix("log:").unwrap_or(f),
        };
        if format == "shortlog" {
            let mailmap = Mailmap::load(repo).await?;
            let mut people: std::collections::BTreeMap<String, Vec<String>> = Default::default();
            for (_, commit) in list.iter().rev() {
                let subject = commit.subject();
                let bare = subject
                    .strip_prefix("[PATCH")
                    .and_then(|s| s.split_once(']'))
                    .map(|s| s.1.trim_start().to_string());
                people
                    .entry(mailmap.map(&commit.author).name)
                    .or_default()
                    .push(bare.unwrap_or(subject));
            }
            for (name, subjects) in people {
                out.push_str(&format!("{name} ({}):\n", subjects.len()));
                for subject in subjects {
                    out.push_str(&format!("{}\n", wrap_text(&subject, 72, 2, 4)));
                }
                out.push('\n');
            }
        } else if format.contains('%') {
            for (n, (oid, commit)) in list.iter().rev().enumerate() {
                let text = format
                    .replace(
                        "%(count)",
                        &format!("{:0w$}", n + 1, w = list.len().to_string().len()),
                    )
                    .replace("%(total)", &list.len().to_string());
                let printer =
                    super::log::printer(repo, Style::User(text, true), &Parsed::default()).await?;
                out.push_str(&format!("{}\n", printer.show(oid, commit, "", None).await?));
            }
            out.push('\n');
        } else {
            bail!("'{format}' is not a valid format string");
        }
        if let Some(origin) = origin {
            let changes = repo
                .diff_trees(
                    Some(repo.commit(&origin).await?.tree),
                    Some(list[0].1.tree),
                    &Pathspec::default(),
                )
                .await?;
            let changes = repo.refine(changes, &self.options, &[]).await?;
            out.push_str(&stat_text(repo, &changes, &self.options, true).await?);
            out.push('\n');
        }
        let mut mail = out.into_bytes();
        self.end(&mut mail, true);
        let name = self.file_name(0, "cover-letter");
        self.put(&name, &mail).await
    }

    async fn one(
        &mut self,
        number: usize,
        oid: &Oid,
        commit: &Commit,
        paths: &Pathspec,
    ) -> Res<Vec<u8>> {
        let repo = self.repo;
        let name = self.file_name(number, &crate::pretty::file_name(&commit.subject()));
        let extra = self.envelope.extra.clone();
        let mut between = "\n".to_string();
        if let Some(mark) = &self.envelope.boundary {
            self.envelope.extra.push_str(&format!(
                "MIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=\"{LEADER}{mark}\"\n\n\
                 This is a multi-part message in MIME format.\n--{LEADER}{mark}\n\
                 Content-Type: text/plain; charset=UTF-8; format=fixed\nContent-Transfer-Encoding: 8bit\n\n"
            ));
            let how = if self.inline { "inline" } else { "attachment" };
            between = format!(
                "\n\n--{LEADER}{mark}\nContent-Type: text/x-patch; name=\"{name}\"\nContent-Transfer-Encoding: 8bit\n\
                 Content-Disposition: {how}; filename=\"{name}\"\n\n"
            );
        }
        let mut text = self.envelope.write(repo, oid, commit);
        self.envelope.extra = extra;
        if let Some(who) = &self.signoff {
            let line = format!("Signed-off-by: {}", who.person());
            if !crate::pretty::trailer_lines(&commit.message)
                .iter()
                .any(|(k, v)| format!("{k}: {v}") == line)
            {
                let head = text.find("\n\n").map_or(0, |at| at + 2);
                let body = text.split_off(head);
                let body = crate::trailer::sign(repo, &body, &line, false)?;
                text.push_str(if commit.body().trim().is_empty() {
                    body.trim_start_matches('\n')
                } else {
                    &body
                });
            }
        }
        let mut dashes = false;
        for (reference, tree) in &self.notes {
            let Some(note) = crate::pretty::note_in(repo, *tree, oid).await? else {
                continue;
            };
            if !dashes {
                text.push_str("---\n");
                dashes = true;
            }
            text.push_str(&match reference.as_str() {
                "refs/notes/commits" => "\nNotes:\n".to_string(),
                name => format!(
                    "\nNotes ({}):\n",
                    name.strip_prefix("refs/notes/").unwrap_or(name)
                ),
            });
            text.push_str(&super::notes::indented(&note));
        }
        let mut mail = text.into_bytes();
        let old = match commit.parents.first() {
            Some(parent) => Some(repo.commit(parent).await?.tree),
            None => None,
        };
        let changes = repo.diff_trees(old, Some(commit.tree), paths).await?;
        let changes = repo.refine(changes, &self.options, &[]).await?;
        if !changes.is_empty() {
            let stat = self.options.formats.stat;
            if !dashes && stat {
                mail.extend(b"---");
            }
            mail.push(b'\n');
            let mut head = self.options.clone();
            head.formats.patch = false;
            let mut patch = self.options.clone();
            patch.formats = crate::patch::Formats {
                patch: true,
                set: true,
                ..Default::default()
            };
            for (options, first) in [(&head, true), (&patch, false)] {
                if first && !options.formats.any() {
                    continue;
                }
                if !first && head.formats.any() {
                    mail.extend(between.bytes());
                }
                repo.host.capture();
                let done = repo.print_changes(&changes, options, true).await;
                let text = repo.host.end_capture();
                done?;
                mail.extend(text);
            }
        }
        let boundary = self.envelope.boundary.clone();
        self.end(&mut mail, boundary.is_none());
        if let Some(mark) = boundary {
            mail.extend(format!("\n--{LEADER}{mark}--\n\n\n").bytes());
        }
        Ok(mail)
    }
}

/// `--base`: where the series starts, and what must be there before it.
async fn bases(repo: &Repo, given: &Parsed, list: &[(Oid, Commit)]) -> Res<Option<Bases>> {
    let config = repo.config.get("format.useautobase");
    let (name, strict) = match given.value("base") {
        Some("auto") => (None, true),
        Some(name) => (Some(name), true),
        None if given.flag("base") == Some(false) => return Ok(None),
        None => match config {
            Some(v) if v.eq_ignore_ascii_case("whenable") => (None, false),
            Some(v) if crate::config::parse_bool(v) == Some(true) => (None, true),
            _ => return Ok(None),
        },
    };
    let found: Res<Oid> = async {
        let base = match name {
            Some(name) => match repo.try_rev(name).await? {
                Some(oid) => repo.peel_commit(oid).await?,
                None => bail!("unknown commit {name}"),
            },
            None => {
                let up = match repo.branch().await? {
                    Some(branch) => repo.upstream_of(&branch).await.ok().flatten(),
                    None => None,
                };
                let Some(up) = up else {
                    bail!(
                        "failed to get upstream, if you want to record base commit automatically,\n\
                         please use git branch --set-upstream-to to track a remote branch.\n\
                         Or you could specify base commit by --base=<base-commit-id> manually"
                    );
                };
                let Some(oid) = repo.resolve_ref(&up).await? else {
                    bail!("failed to resolve '{up}' as a valid ref");
                };
                let all: Vec<Oid> = list.iter().map(|c| c.0).collect();
                match repo.merge_bases(oid, &all).await?[..] {
                    [one] => one,
                    _ => bail!("could not find exact merge base"),
                }
            }
        };
        let mut low: Vec<Oid> = list.iter().map(|c| c.0).collect();
        while low.len() > 1 {
            let mut next = Vec::new();
            for pair in low.chunks(2) {
                next.push(match pair {
                    [a, b] => match repo.merge_bases(*a, &[*b]).await?[..] {
                        [one] => one,
                        _ => bail!("failed to find exact merge base"),
                    },
                    _ => pair[0],
                });
            }
            low = next;
        }
        if !repo.is_ancestor(base, low[0]).await? {
            bail!("base commit should be the ancestor of revision list");
        }
        if list.iter().any(|c| c.0 == base) {
            bail!("base commit shouldn't be in revision list");
        }
        Ok(base)
    }
    .await;
    let base = match found {
        Ok(base) => base,
        Err(e) if !strict && e.is_recoverable() => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut revs = RevArgs::default();
    for (oid, _) in list {
        revs.revs.push(Rev {
            name: oid.hex(),
            oid: *oid,
            role: Role::Plain,
            range: true,
        });
    }
    revs.revs.push(Rev {
        name: base.hex(),
        oid: base,
        role: Role::Hidden,
        range: true,
    });
    let mut given = Parsed::default();
    for name in ["no-merges", "topo-order"] {
        given.given.push((name.into(), None));
        given.before.push(0);
    }
    let everything = Pathspec::default();
    let mut patches = Vec::new();
    for (oid, commit) in super::log::pick(repo, &given, &revs, &everything).await? {
        if !list.iter().any(|c| c.0 == oid) {
            patches.extend(super::log::patch_id(repo, &commit, &everything).await?);
        }
    }
    patches.reverse();
    Ok(Some(Bases { base, patches }))
}

pub(crate) async fn format_patch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let mut given = parse("format-patch", &SPEC, args, Unknown::Unrecognized)?;
    let repo = &*repo;
    let config = &repo.config;
    for name in [
        "interdiff",
        "range-diff",
        "range-diff-notes",
        "creation-factor",
    ] {
        if given.has(name) {
            bail!("option '--{name}' is not supported");
        }
    }
    super::log::refuse(&given)?;

    let keep = given.has("keep-subject");
    let numbered_config = config.get("format.numbered");
    let mut auto = true;
    let mut numbered = false;
    if let Some(value) = numbered_config
        && !value.eq_ignore_ascii_case("auto")
    {
        numbered = crate::config::parse_bool(value) == Some(true);
        auto = numbered;
    }
    match given.last_of(&["numbered", "no-numbered"]) {
        Some("numbered") => (numbered, auto) = (true, true),
        Some(_) => (numbered, auto) = (false, false),
        None if keep => numbered = false,
        None => {}
    }
    if numbered && keep {
        bail!("options '-n' and '-k' cannot be used together");
    }
    let mut prefix = config
        .get("format.subjectprefix")
        .unwrap_or("PATCH")
        .to_string();
    if let Some(p) = given.value("subject-prefix") {
        prefix = p.to_string();
    }
    if given.has("rfc") {
        let rfc = given.value("rfc").unwrap_or("RFC");
        prefix = match rfc.strip_prefix('-') {
            _ if rfc.is_empty() => prefix,
            Some(after) => format!("{prefix} {after}"),
            None => format!("{rfc} {prefix}"),
        };
    }
    if keep && (given.has("subject-prefix") || given.has("rfc")) {
        bail!("options '--subject-prefix/--rfc' and '-k' cannot be used together");
    }
    let reroll = given.value("reroll-count").map(str::to_string);
    if let Some(n) = &reroll {
        prefix = format!("{prefix} v{n}");
    }

    let mut extra: String = both(repo, &given, "format.headers", "add-header")
        .iter()
        .map(|h| format!("{h}\n"))
        .collect();
    // `--add-header="To: x"` goes with the others.
    let mut to = both(repo, &given, "format.to", "to");
    let mut cc = both(repo, &given, "format.cc", "cc");
    let headers = std::mem::take(&mut extra);
    let (mut more_to, mut more_cc) = (Vec::new(), Vec::new());
    for line in headers.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("to: ") {
            more_to.push(line[4..].trim_end().to_string());
        } else if lower.starts_with("cc: ") {
            more_cc.push(line[4..].trim_end().to_string());
        } else {
            extra.push_str(line);
        }
    }
    to.splice(0..0, more_to);
    cc.splice(0..0, more_cc);
    extra.push_str(&address_list("To", &to));
    extra.push_str(&address_list("Cc", &cc));

    let own = || {
        repo.ident("committer").map(|who| Ident {
            time: 0,
            zone: 0,
            ..who
        })
    };
    let from = match (given.flag("from"), given.value("from")) {
        (Some(false), _) => None,
        (Some(true), Some(text)) => Some(ident(text)?),
        (Some(true), None) => Some(own()?),
        (None, _) => match config.get("format.from") {
            Some(v) => match crate::config::parse_bool(v) {
                Some(true) => Some(own()?),
                Some(false) => None,
                None => Some(ident(v)?),
            },
            None => None,
        },
    };

    let mut revs = RevArgs::read(repo, &given).await?;
    let paths = repo.pathspec(&revs.paths)?;
    let mut options = DiffOptions::from_config(repo, false)?;
    options.apply(repo, &given)?;
    let f = options.formats;
    for (on, name) in [
        (f.name_only, "--name-only"),
        (f.name_status, "--name-status"),
        (f.check, "--check"),
        (given.has("remerge-diff"), "--remerge-diff"),
    ] {
        if on {
            bail!("{name} does not make sense");
        }
    }
    let only_patch = crate::patch::Formats {
        patch: false,
        set: false,
        ..f
    };
    if given.last_of(&["no-stat"]).is_none() && !only_patch.any() {
        options.formats.stat = true;
        options.formats.summary = true;
    }
    options.formats.patch = true;
    if options.stat_width == 0
        || !given
            .given
            .iter()
            .any(|(n, v)| n == "stat-width" || n == "stat" && v.is_some())
    {
        options.stat_width = 72;
    }
    options.binary = !options.text && given.flag("binary") != Some(false);
    if given.value("color") != Some("always") {
        options.color = false;
    }
    if given
        .last_of(&["no-prefix", "src-prefix", "dst-prefix", "default-prefix"])
        .is_none()
    {
        if config.bool("format.noprefix") == Some(true) {
            options.prefixes = Default::default();
        } else if config.bool("diff.noprefix") == Some(true) {
            options.prefixes = ("a/".into(), "b/".into());
        }
    }

    let stdout = given.has("stdout");
    let dir = given.value("output-directory").map(str::to_string);
    if stdout && dir.is_some() {
        bail!("options '--stdout' and '--output-directory' cannot be used together");
    }
    let dir = if stdout {
        None
    } else {
        Some(
            dir.or(config.get("format.outputdirectory").map(str::to_string))
                .unwrap_or_default(),
        )
    };

    let mut branch: Option<String> = None;
    super::log::default_head(repo, &mut revs).await?;
    if let [_] = &revs.revs[..] {
        let mut head = revs.revs[0].name == "HEAD";
        if given.last_of(&["max-count", "#"]).is_none() && !given.has("root") {
            let Some(oid) = repo.head().await? else {
                bail!("bad object HEAD");
            };
            revs.revs[0].role = Role::Hidden;
            revs.revs.push(Rev {
                name: "HEAD".into(),
                oid,
                role: Role::Plain,
                range: true,
            });
            head = true;
        }
        if head {
            branch = Some(repo.branch().await?.unwrap_or_default());
        }
    }
    if branch.is_none() {
        let mut shown = revs.revs.iter().filter(|r| !r.is_hidden());
        if let (Some(one), None) = (shown.next(), shown.next())
            && let Some(oid) = repo
                .resolve_ref(&format!("refs/heads/{}", one.name))
                .await?
            && oid == one.oid
        {
            branch = Some(one.name.clone());
        }
    }
    let upstream = given.has("ignore-if-in-upstream");
    if !given
        .given
        .iter()
        .any(|(n, _)| ["no-max-parents", "max-parents", "merges"].contains(&n.as_str()))
    {
        given.given.push(("no-merges".into(), None));
        given.before.push(given.args.len());
    }
    let mut list = super::log::pick(repo, &given, &revs, &paths).await?;
    if upstream && !list.is_empty() {
        let mut other = RevArgs::default();
        for rev in &revs.revs {
            let role = if rev.is_hidden() {
                Role::Plain
            } else {
                Role::Hidden
            };
            other.revs.push(Rev {
                role,
                ..rev.clone()
            });
        }
        let mut plain = Parsed::default();
        plain.given.push(("no-merges".into(), None));
        plain.before.push(0);
        let everything = Pathspec::default();
        let mut known = BTreeSet::new();
        for (_, commit) in super::log::pick(repo, &plain, &other, &everything).await? {
            known.extend(super::log::patch_id(repo, &commit, &everything).await?);
        }
        let mut left = Vec::new();
        for (oid, commit) in list {
            if super::log::patch_id(repo, &commit, &everything)
                .await?
                .is_none_or(|id| !known.contains(&id))
            {
                left.push((oid, commit));
            }
        }
        list = left;
    }
    if list.is_empty() {
        return Ok(0);
    }
    let own_oids: BTreeSet<Oid> = list.iter().map(|c| c.0).collect();
    let edge: BTreeSet<Oid> = list
        .iter()
        .flat_map(|c| &c.1.parents)
        .filter(|p| !own_oids.contains(*p))
        .copied()
        .collect();
    let origin = if edge.len() == 1 {
        edge.first().copied()
    } else {
        None
    };

    let format = given.value("commit-list-format");
    let cover = match given.flag("cover-letter") {
        Some(on) => on,
        None if format.is_some() => true,
        None => match config.get("format.coverletter") {
            Some(v) if v.eq_ignore_ascii_case("auto") => list.len() > 1,
            Some(v) => crate::config::parse_bool(v) == Some(true),
            None => false,
        },
    };
    let format = format
        .or(config.get("format.commitlistformat"))
        .unwrap_or("shortlog")
        .to_string();
    if !keep && auto && (list.len() > 1 || cover) {
        numbered = true;
    }
    let start = given
        .number("start-number")?
        .filter(|n| *n >= 0)
        .unwrap_or(1) as usize;
    let thread = match (given.flag("thread"), given.value("thread")) {
        (Some(false), _) => Thread::Off,
        (Some(true), None | Some("shallow")) => Thread::Shallow,
        (Some(true), Some("deep")) => Thread::Deep,
        (Some(true), Some(other)) => {
            return Err(crate::args::usage(
                "format-patch",
                &format!("invalid thread style: {other}"),
            ));
        }
        (None, _) => match config.get("format.thread") {
            Some(v) if v.eq_ignore_ascii_case("deep") => Thread::Deep,
            Some(v)
                if v.eq_ignore_ascii_case("shallow")
                    || crate::config::parse_bool(v) == Some(true) =>
            {
                Thread::Shallow
            }
            _ => Thread::Off,
        },
    };
    let signature = match (given.flag("signature"), given.value("signature")) {
        (Some(false), _) => String::new(),
        (_, Some(text)) => text.to_string(),
        _ => {
            let file = given.value("signature-file").or(config
                .get("format.signaturefile")
                .filter(|_| config.get("format.signature").is_none()));
            match (file, config.get("format.signature")) {
                (Some(path), _) => match repo
                    .host
                    .read_opt(
                        &repo
                            .host
                            .resolve(&crate::config::expand_home(&repo.host, path)),
                    )
                    .await?
                {
                    Some(text) => String::from_utf8_lossy(&text).into_owned(),
                    None => {
                        bail!("unable to read signature file '{path}': No such file or directory")
                    }
                },
                (None, Some(text)) => text.to_string(),
                (None, None) => crate::UPSTREAM_VERSION.to_string(),
            }
        }
    };
    let attach = match given.last_of(&["attach", "no-attach", "inline"]) {
        Some("no-attach") => None,
        Some(name) => Some(
            given
                .value(name)
                .unwrap_or(crate::UPSTREAM_VERSION)
                .to_string(),
        ),
        None => config
            .get("format.attach")
            .filter(|v| !v.is_empty())
            .map(|v| {
                if v == "true" {
                    crate::UPSTREAM_VERSION
                } else {
                    v
                }
                .to_string()
            }),
    };
    let signoff = given
        .flag("signoff")
        .or(config.bool("format.signoff"))
        .unwrap_or(false);
    let suffix = given
        .value("suffix")
        .or(config.get("format.suffix"))
        .unwrap_or(".patch")
        .to_string();
    let notes = {
        let mut names: Vec<String> = Vec::new();
        for (name, value) in std::iter::once((
            "notes".to_string(),
            config.get("format.notes").map(str::to_string),
        ))
        .filter(|(_, v)| v.is_some())
        .chain(
            given
                .given
                .iter()
                .filter(|(n, _)| ["notes", "no-notes", "show-notes"].contains(&n.as_str()))
                .cloned(),
        ) {
            match (
                name.as_str(),
                value.as_deref().map(|v| (v, crate::config::parse_bool(v))),
            ) {
                ("no-notes", _) | (_, Some((_, Some(false)))) => names.clear(),
                (_, None | Some((_, Some(true)))) => {
                    names.push(super::notes::notes_ref(repo, None))
                }
                (_, Some((v, None))) => names.push(if v.starts_with("refs/") {
                    v.into()
                } else {
                    format!("refs/notes/{}", v.trim_start_matches("notes/"))
                }),
            }
        }
        let mut out = Vec::new();
        for name in names {
            if let Some(oid) = repo.resolve_ref(&name).await? {
                out.push((name, repo.tree_of(oid).await?));
            }
        }
        out
    };
    let bases = bases(repo, &given, &list).await?;
    if let Some(dir) = dir.as_deref().filter(|d| !d.is_empty()) {
        repo.host.mkdirs(&vfs_join(&repo.host.cwd, dir)).await?;
    }
    let mut refs = Vec::new();
    if let Some(id) = given.value("in-reply-to") {
        refs.push(clean_id(id)?);
    }
    let signer = if signoff {
        Some(repo.ident("committer")?)
    } else {
        None
    };
    let mut job = Job {
        repo,
        given: &given,
        options,
        envelope: Envelope {
            from,
            force_from: given
                .flag("force-in-body-from")
                .or(config.bool("format.forceinbodyfrom"))
                .unwrap_or(false),
            plain_headers: !given
                .flag("encode-email-headers")
                .or(config.bool("format.encodeemailheaders"))
                .unwrap_or(true),
            keep_subject: keep,
            zero: given.has("zero-commit"),
            refs,
            extra,
            boundary: attach,
            eight_bit: signer.as_ref().is_some_and(|w| !w.person().is_ascii()),
            mboxrd: stdout
                && (given.value("pretty") == Some("mboxrd")
                    || config.bool("format.mboxrd") == Some(true)),
            ..Default::default()
        },
        prefix: if keep { String::new() } else { prefix },
        longest: given
            .number("filename-max-length")?
            .or(config.int("format.filenamemaxlength"))
            .unwrap_or(64)
            .max(5 + suffix.len() as i64) as usize,
        suffix,
        dir,
        reroll,
        total: numbered.then(|| list.len() + start - 1),
        signature,
        bases,
        signoff: signer,
        inline: given.last_of(&["attach", "inline"]) == Some("inline"),
        notes,
    };
    if cover {
        if thread != Thread::Off {
            job.new_id("cover");
        }
        job.envelope.tag = job.tag(0);
        job.cover(
            &list,
            origin,
            &format,
            branch.as_deref().filter(|b| !b.is_empty()),
        )
        .await?;
    }
    for (n, (oid, commit)) in list.iter().rev().enumerate() {
        repo.host.tick(20).await?;
        let number = start + n;
        if thread != Thread::Off {
            if let Some(id) = job.envelope.message_id.take()
                && !(thread == Thread::Shallow
                    && !job.envelope.refs.is_empty()
                    && (!cover || number > 1))
            {
                job.envelope.refs.push(id);
            }
            job.new_id(&oid.hex());
        }
        job.envelope.tag = job.tag(number);
        let mut mail = job.one(number, oid, commit, &paths).await?;
        if stdout && (n > 0 || cover) {
            // One blank line sets mails on the same output apart.
            if n > 0 {
                mail.insert(0, b'\n');
            }
        }
        let name = job.file_name(number, &crate::pretty::file_name(&commit.subject()));
        job.put(&name, &mail).await?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_subjects_fold() {
        let mut out = "Subject: [PATCH] ".to_string();
        fold(&mut out, &"word ".repeat(20));
        assert!(out.lines().all(|l| l.len() <= 78), "{out}");
        assert_eq!(out.lines().count(), 2);
        assert!(out.lines().nth(1).unwrap().starts_with(" word"));
    }

    #[test]
    fn encoded_words_keep_letters_whole() {
        let mut out = "Subject: ".to_string();
        let text = "é".repeat(60);
        encode_words(&mut out, &text, false);
        assert!(out.lines().all(|l| l.trim_start().len() <= 76), "{out}");
        let info = crate::mail::read_mail(
            format!("From: a <a@b>\n{out}\n\nx\n").as_bytes(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(info.subject, text);
    }

    #[test]
    fn names_are_quoted() {
        let mut out = String::new();
        add_person(
            &mut out,
            &Ident {
                name: "A \"B\" C.".into(),
                email: "a@b".into(),
                time: 0,
                zone: 0,
            },
            true,
        );
        assert_eq!(out, "From: \"A \\\"B\\\" C.\" <a@b>\n");
    }
}
