//! `am`: apply patches that came as mail, one commit for each. Also
//! `mailinfo` and `mailsplit`, which do the first half of that.

use bashkit::vfs_join;

use super::apply::apply_text;
use super::commit::{Cleanup, clean_message};
use super::pick::{drop_files, file, hint, put_file, put_merged, record};
use crate::args::{Parsed, Unknown, parse};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::Index;
use crate::mail::{Info, InfoOptions, Keep, QuotedCr, SplitOptions, read_mail, split_mbox};
use crate::merge::MergeOptions;
use crate::object::{Ident, is_blank_line};
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;

const DIR: &str = "rebase-apply";

const AM: &str = "i|interactive b|binary! 3|3way q|quiet s|signoff u|utf8 k|keep keep-non-patch m|message-id \
    keep-cr c|scissors quoted-cr=! whitespace=! ignore-space-change! ignore-whitespace! directory=! exclude=! include=! \
    C=! p=! patch-format=! reject! resolvemsg= n|no-verify! verify! continue! r|resolved! skip! abort! quit! \
    show-current-patch?! retry! allow-empty! committer-date-is-author-date ignore-date rerere-autoupdate \
    S|gpg-sign? empty=! rebasing!";

fn at(name: &str) -> String {
    format!("{DIR}/{name}")
}

pub(super) use crate::object::sq;

/// Words that `sq` wrote, apart by blanks.
fn unquote_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while chars.next_if(|c| c.is_whitespace()).is_some() || chars.peek().is_some() {
        let mut word = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next_if(|c| quoted || !c.is_whitespace()) {
            match c {
                '\'' => quoted = !quoted,
                '\\' if !quoted => word.extend(chars.next()),
                c => word.push(c),
            }
        }
        if !word.is_empty() {
            out.push(word);
        }
    }
    out
}

struct Am {
    next: usize,
    last: usize,
    threeway: bool,
    quiet: bool,
    signoff: bool,
    utf8: bool,
    keep: Keep,
    message_id: bool,
    scissors: Option<bool>,
    quoted_cr: Option<String>,
    apply: Vec<String>,
    verify: bool,
    empty: Option<String>,
    author_date: bool,
    now: bool,
    resolve_message: Option<String>,
    /// Answers for `--interactive`, a line each.
    ask: Option<Vec<u8>>,
}

/// What is known of the patch at hand.
struct Mail {
    author: Author,
    message: String,
}

#[derive(Clone, Default)]
struct Author {
    name: String,
    email: String,
    date: String,
}

impl Am {
    fn new(repo: &Repo, given: &Parsed) -> Self {
        let mut this = Self {
            next: 1,
            last: 0,
            threeway: repo.config.bool("am.threeway") == Some(true),
            quiet: false,
            signoff: false,
            utf8: true,
            keep: Keep::Nothing,
            message_id: repo.config.bool("am.messageid") == Some(true),
            scissors: None,
            quoted_cr: None,
            apply: Vec::new(),
            verify: true,
            empty: None,
            author_date: false,
            now: false,
            resolve_message: None,
            ask: None,
        };
        this.options(given);
        this
    }

    /// Options count also when a patch is taken up again.
    fn options(&mut self, given: &Parsed) {
        let set = |name: &str, to: &mut bool| {
            if let Some(on) = given.flag(name) {
                *to = on;
            }
        };
        set("3way", &mut self.threeway);
        set("quiet", &mut self.quiet);
        set("signoff", &mut self.signoff);
        set("utf8", &mut self.utf8);
        set("message-id", &mut self.message_id);
        set("committer-date-is-author-date", &mut self.author_date);
        set("ignore-date", &mut self.now);
        match given.last_of(&["keep", "no-keep", "keep-non-patch", "no-keep-non-patch"]) {
            Some("keep") => self.keep = Keep::All,
            Some("keep-non-patch") => self.keep = Keep::Brackets,
            Some(_) => self.keep = Keep::Nothing,
            None => {}
        }
        self.scissors = given.flag("scissors").or(self.scissors);
        self.quoted_cr = given
            .value("quoted-cr")
            .map(str::to_string)
            .or(self.quoted_cr.take());
        self.verify = given.last_of(&["no-verify", "verify"]) != Some("no-verify");
        self.empty = given.value("empty").map(str::to_string);
        self.resolve_message = given.value("resolvemsg").map(str::to_string);
        for (name, value) in &given.given {
            match name.as_str() {
                "whitespace" | "directory" | "exclude" | "include" => {
                    self.apply
                        .push(format!("--{name}={}", value.as_deref().unwrap_or("")));
                }
                "C" | "p" => self
                    .apply
                    .push(format!("-{name}{}", value.as_deref().unwrap_or(""))),
                "ignore-space-change" | "ignore-whitespace" | "reject" => {
                    self.apply.push(format!("--{name}"))
                }
                _ => {}
            }
        }
    }

    /// The options and place of a session that waits for help.
    async fn load(repo: &Repo) -> Res<Option<Self>> {
        let number = async |name: &str| -> Res<Option<usize>> {
            Ok(file(repo, &at(name))
                .await?
                .and_then(|t| t.trim().parse().ok()))
        };
        let (Some(next), Some(last)) = (number("next").await?, number("last").await?) else {
            return Ok(None);
        };
        let get = async |name: &str| -> Res<String> {
            Ok(file(repo, &at(name))
                .await?
                .unwrap_or_default()
                .trim()
                .to_string())
        };
        let on = async |name: &str| -> Res<bool> { Ok(get(name).await? == "t") };
        Ok(Some(Self {
            next,
            last,
            threeway: on("threeway").await?,
            quiet: on("quiet").await?,
            signoff: on("sign").await?,
            utf8: on("utf8").await?,
            keep: match get("keep").await?.as_str() {
                "t" => Keep::All,
                "b" => Keep::Brackets,
                _ => Keep::Nothing,
            },
            message_id: on("messageid").await?,
            scissors: match get("scissors").await?.as_str() {
                "t" => Some(true),
                "f" => Some(false),
                _ => None,
            },
            quoted_cr: Some(get("quoted-cr").await?).filter(|v| !v.is_empty()),
            apply: unquote_words(&get("apply-opt").await?),
            verify: true,
            empty: None,
            author_date: false,
            now: false,
            resolve_message: None,
            ask: None,
        }))
    }

    async fn say(&self, repo: &Repo, text: impl std::fmt::Display) -> Res<()> {
        if self.quiet {
            Ok(())
        } else {
            repo.host.out(format!("{text}\n")).await
        }
    }

    async fn mail(&self, repo: &Repo) -> Res<Mail> {
        let message = file(repo, &at("final-commit")).await?;
        let script = file(repo, &at("author-script")).await?.unwrap_or_default();
        let get = |key: &str| {
            script
                .lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(|v| unquote_words(v).concat())
                .unwrap_or_default()
        };
        Ok(Mail {
            author: Author {
                name: get("GIT_AUTHOR_NAME"),
                email: get("GIT_AUTHOR_EMAIL"),
                date: get("GIT_AUTHOR_DATE"),
            },
            message: message.unwrap_or_default(),
        })
    }

    /// Say how to go on, and stop.
    async fn needs_help(&self, repo: &Repo) -> Res<GitError> {
        if let Some(text) = &self.resolve_message {
            hint(repo, "mergeConflict", text).await?;
            return Ok(GitError::silent(128));
        }
        let name = if self.ask.is_some() { "am -i" } else { "am" };
        let mut text = format!(
            "When you have resolved this problem, run \"git {name} --continue\".\n\
             If you prefer to skip this patch, run \"git {name} --skip\" instead.\n"
        );
        let clean = {
            let index = Index::load(repo).await?;
            repo.diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
                .await?
                .is_empty()
        };
        if clean && self.patch(repo).await?.is_empty() {
            text.push_str(&format!(
                "To record the empty patch as an empty commit, run \"git {name} --allow-empty\".\n"
            ));
        }
        text.push_str(&format!(
            "To restore the original branch and stop patching, run \"git {name} --abort\"."
        ));
        hint(repo, "mergeConflict", &text).await?;
        Ok(GitError::silent(128))
    }

    async fn patch(&self, repo: &Repo) -> Res<Vec<u8>> {
        Ok(repo
            .host
            .read_opt(&vfs_join(&repo.git_dir, at("patch")))
            .await?
            .unwrap_or_default())
    }

    fn mail_path(&self, repo: &Repo) -> std::path::PathBuf {
        vfs_join(&repo.git_dir, at(&format!("{:04}", self.next)))
    }

    /// Take a mail apart into the files of the session. `None`: skip it.
    async fn open_mail(&self, repo: &Repo, data: &[u8]) -> Res<Option<Mail>> {
        let options = InfoOptions {
            keep: self.keep,
            message_id: self.message_id,
            scissors: self
                .scissors
                .or(repo.config.bool("mailinfo.scissors"))
                .unwrap_or(false),
            inbody: true,
            charset: self.utf8.then(|| {
                repo.config
                    .get("i18n.commitencoding")
                    .unwrap_or("UTF-8")
                    .to_string()
            }),
            quoted_cr: quoted_cr(
                self.quoted_cr
                    .as_deref()
                    .or(repo.config.get("mailinfo.quotedcr")),
            )?,
        };
        let _room = repo.host.lease(data.len() * 2)?;
        repo.host.tick(data.len() as u64 / 64 + 1).await?;
        let info = match read_mail(data, &options) {
            Ok(info) => info,
            Err(e) => {
                repo.host.err(format!("error: {e}\n")).await?;
                bail!("could not parse patch");
            }
        };
        warn_cr(&repo.host, &info).await?;
        let dir = vfs_join(&repo.git_dir, DIR);
        repo.host
            .write(&vfs_join(&dir, "info"), info_text(&info).as_bytes())
            .await?;
        repo.host
            .write(&vfs_join(&dir, "msg"), &info.message)
            .await?;
        repo.host
            .write(&vfs_join(&dir, "patch"), &info.patch)
            .await?;
        if info.name == "Mail System Internal Data" {
            return Ok(None);
        }
        let text = format!(
            "{}\n\n{}",
            info.subject,
            String::from_utf8_lossy(&info.message)
        );
        let mut message = clean_message(&text, Cleanup::Whitespace, "#");
        if self.signoff {
            message = self.signed(repo, &message)?;
        }
        Ok(Some(Mail {
            author: Author {
                name: info.name,
                email: info.email,
                date: info.date,
            },
            message,
        }))
    }

    fn signed(&self, repo: &Repo, message: &str) -> Res<String> {
        let who = repo.ident("committer")?;
        let line = format!("Signed-off-by: {}", who.person());
        crate::trailer::sign(repo, message, &line, false)
    }

    /// Apply the patch to index and files. `other` stands in for the index.
    async fn try_patch(&self, repo: &Repo, other: Option<&mut Index>, silent: bool) -> Res<bool> {
        let mut args = vec![
            if other.is_some() {
                "--cached"
            } else {
                "--index"
            }
            .to_string(),
        ];
        args.extend(self.apply.iter().cloned());
        let data = self.patch(repo).await?;
        let name = format!("{}/{}", repo.show_git_dir(), at("patch"));
        if silent {
            args.push("--quiet".into());
            repo.host.capture();
        }
        let done = apply_text(repo, &args, &name, data, other).await;
        if silent {
            repo.host.end_capture();
        }
        match done {
            Ok(code) => Ok(code == 0),
            Err(e) if e.is_recoverable() => {
                if !silent {
                    repo.host.err(e.text()).await?;
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Merge with a tree made of the versions that the patch names.
    async fn threeway(&self, repo: &Repo, subject: &str) -> Res<Result<(), String>> {
        let ours = match repo.head_tree().await? {
            Some(tree) => tree,
            None => repo.odb.write(crate::object::Kind::Tree, b"").await?,
        };
        let mut index = Index::default();
        let mut args = self.apply.clone();
        args.push("--build-fake-ancestor=patch-merge-index".into());
        let name = format!("{}/{}", repo.show_git_dir(), at("patch"));
        match apply_text(
            repo,
            &args,
            &name,
            self.patch(repo).await?,
            Some(&mut index),
        )
        .await
        {
            Ok(0) => {}
            Ok(_) => return Ok(Err("could not build fake ancestor".into())),
            Err(e) if e.is_recoverable() => {
                repo.host.err(e.text()).await?;
                return Ok(Err("could not build fake ancestor".into()));
            }
            Err(e) => return Err(e),
        }
        let base = index.write_tree(&repo.odb).await?;
        self.say(repo, "Using index info to reconstruct a base tree...")
            .await?;
        if !self.quiet {
            for change in repo
                .diff_tree_index(Some(ours), &index, &Pathspec::default())
                .await?
            {
                let letter = change.status.letter();
                if matches!(letter, 'A' | 'M') {
                    repo.host
                        .out(format!("{letter}\t{}\n", repo.quote(change.path())))
                        .await?;
                }
            }
        }
        if !self.try_patch(repo, Some(&mut index), false).await? {
            return Ok(Err(
                "Did you hand edit your patch?\nIt does not apply to blobs recorded in its index."
                    .into(),
            ));
        }
        let theirs = index.write_tree(&repo.odb).await?;
        self.say(repo, "Falling back to patching base and 3-way merge...")
            .await?;
        let mut options =
            MergeOptions::from_config(repo, ["constructed fake ancestor", "HEAD", subject])?;
        options.dir_renames = None;
        let merged = repo.merge_trees(Some(base), ours, theirs, &options).await?;
        let mut index = Index::load(repo).await?;
        put_merged(repo, &mut index, ours, &merged, "merge").await?;
        index.save(repo).await?;
        if !self.quiet {
            for message in &merged.messages {
                repo.host.out(format!("{message}\n")).await?;
            }
        }
        Ok(if merged.conflicts.is_empty() {
            Ok(())
        } else {
            Err("Failed to merge in the changes.".into())
        })
    }

    async fn commit(&self, repo: &Repo) -> Res<()> {
        if self.verify && repo.host.hook(repo, "pre-applypatch", &[]).await? != 0 {
            return Err(GitError::silent(1));
        }
        let mut index = Index::load(repo).await?;
        if index.has_conflicts() {
            return Err(GitError::error(128, "error building trees"));
        }
        let tree = index.write_tree(&repo.odb).await?;
        let head = repo.head().await?;
        if head.is_none() && !self.quiet {
            repo.host.err("applying to an empty history\n").await?;
        }
        let mail = self.mail(repo).await?;
        let mut committer = repo.ident("committer")?;
        if mail.author.name.is_empty() {
            bail!("empty ident name (for <{}>) not allowed", mail.author.email);
        }
        let mut author = Ident {
            name: mail.author.name,
            email: mail.author.email,
            time: committer.time,
            zone: committer.zone,
        };
        let clock = crate::date::local_zone(repo, repo.host.now());
        (author.time, author.zone) = match mail.author.date.as_str() {
            _ if self.now => (repo.host.now(), clock),
            "" => (repo.host.now(), clock),
            date => crate::date::parse_exact(repo, date)
                .ok_or_else(|| crate::error::fatal!("invalid date format: {date}"))?,
        };
        if self.author_date {
            (committer.time, committer.zone) = (author.time, author.zone);
        }
        let reason = repo
            .host
            .var_set("GIT_REFLOG_ACTION")
            .unwrap_or("am")
            .to_string();
        record(
            repo,
            tree,
            head.into_iter().collect(),
            author,
            committer,
            mail.message,
            &reason,
        )
        .await?;
        index.save(repo).await?;
        repo.host.hook(repo, "post-applypatch", &[]).await?;
        Ok(())
    }

    /// `--interactive`: whether to take this patch.
    async fn wanted(&mut self, repo: &Repo) -> Res<bool> {
        loop {
            let Some(answers) = &mut self.ask else {
                return Ok(true);
            };
            let line = "--------------------------";
            let end = answers
                .iter()
                .position(|b| *b == b'\n')
                .map_or(answers.len(), |n| n + 1);
            let answer: Vec<u8> = answers.drain(..end).collect();
            let message = file(repo, &at("final-commit")).await?.unwrap_or_default();
            repo.host.out(format!("Commit Body is:\n{line}\n{message}{line}\nApply? [y]es/[n]o/[e]dit/[v]iew patch/[a]ccept all: ")).await?;
            match answer.first().map(u8::to_ascii_lowercase) {
                None => bail!("unable to read from stdin; aborting"),
                Some(b'y') => return Ok(true),
                Some(b'n') => return Ok(false),
                Some(b'a') => self.ask = None,
                Some(b'e') => {
                    repo.host
                        .edit(repo, &vfs_join(&repo.git_dir, at("final-commit")))
                        .await?
                }
                Some(b'v') => {
                    let patch = self.patch(repo).await?;
                    repo.host.out(patch).await?;
                }
                _ => {}
            }
        }
    }

    async fn advance(&mut self, repo: &Repo) -> Res<()> {
        drop_files(
            repo,
            &[&at("author-script"), &at("final-commit"), "REBASE_HEAD"],
        )
        .await?;
        self.next += 1;
        put_file(repo, &at("next"), &format!("{}\n", self.next)).await?;
        let head = repo.head().await?.map(|h| h.hex()).unwrap_or_default();
        put_file(repo, &at("abort-safety"), &format!("{head}\n")).await
    }

    async fn run(&mut self, repo: &Repo, mut resume: bool) -> Res<i32> {
        drop_files(repo, &[&at("dirtyindex")]).await?;
        let mut index = Index::load(repo).await?;
        repo.diff_index_work(&mut index, &Pathspec::default())
            .await?;
        index.save(repo).await?;
        let staged = repo
            .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
            .await?;
        if !staged.is_empty() {
            put_file(repo, &at("dirtyindex"), "t\n").await?;
            let names: Vec<&str> = staged.iter().map(|c| c.path()).collect();
            bail!(
                "Dirty index: cannot apply patches (dirty: {})",
                names.join(" ")
            );
        }
        while self.next <= self.last {
            repo.host.tick(50).await?;
            let path = self.mail_path(repo);
            let Some(data) = repo.host.read_opt(&path).await? else {
                self.advance(repo).await?;
                resume = false;
                continue;
            };
            let mail = if resume {
                self.check_resume(repo).await?
            } else {
                match self.open_mail(repo, &data).await? {
                    Some(mail) => {
                        let who = &mail.author;
                        let text = format!(
                            "GIT_AUTHOR_NAME={}\nGIT_AUTHOR_EMAIL={}\nGIT_AUTHOR_DATE={}\n",
                            sq(&who.name),
                            sq(&who.email),
                            sq(&who.date)
                        );
                        put_file(repo, &at("author-script"), &text).await?;
                        put_file(repo, &at("final-commit"), &mail.message).await?;
                        mail
                    }
                    None => {
                        self.advance(repo).await?;
                        continue;
                    }
                }
            };
            resume = false;
            drop(data);
            let mut subject = mail.message.lines().next().unwrap_or("").to_string();
            if self.ask.is_some() {
                if !self.wanted(repo).await? {
                    self.advance(repo).await?;
                    continue;
                }
                subject = self
                    .mail(repo)
                    .await?
                    .message
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
            }
            let mut keep = false;
            if self.patch(repo).await?.is_empty() {
                match self.empty.as_deref() {
                    Some("drop") => {
                        self.say(repo, format!("Skipping: {subject}")).await?;
                        self.advance(repo).await?;
                        continue;
                    }
                    Some("keep") => {
                        keep = true;
                        self.say(repo, format!("Creating an empty commit: {subject}"))
                            .await?;
                    }
                    _ => {
                        repo.host.out("Patch is empty.\n").await?;
                        return Err(self.needs_help(repo).await?);
                    }
                }
            }
            if self.verify {
                let path = vfs_join(&repo.git_dir, at("final-commit"));
                if repo
                    .host
                    .hook(repo, "applypatch-msg", &[&path.display().to_string()])
                    .await?
                    != 0
                {
                    return Err(GitError::silent(1));
                }
                subject = self
                    .mail(repo)
                    .await?
                    .message
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
            }
            if !keep {
                self.say(repo, format!("Applying: {subject}")).await?;
                let mut done = self.try_patch(repo, None, self.threeway).await?;
                if !done && self.threeway {
                    match self.threeway(repo, &subject).await? {
                        Ok(()) => {
                            done = true;
                            let index = Index::load(repo).await?;
                            if repo
                                .diff_tree_index(
                                    repo.head_tree().await?,
                                    &index,
                                    &Pathspec::default(),
                                )
                                .await?
                                .is_empty()
                            {
                                self.say(repo, "No changes -- Patch already applied.")
                                    .await?;
                                self.advance(repo).await?;
                                continue;
                            }
                        }
                        Err(why) => repo.host.err(format!("error: {why}\n")).await?,
                    }
                }
                if !done {
                    repo.host
                        .out(format!("Patch failed at {:04} {subject}\n", self.next))
                        .await?;
                    if repo.config.bool("advice.amworkdir") != Some(false) {
                        repo.host.err("hint: Use 'git am --show-current-patch=diff' to see the failed patch\n").await?;
                    }
                    return Err(self.needs_help(repo).await?);
                }
            }
            self.commit(repo).await?;
            self.advance(repo).await?;
        }
        repo.host.remove_all(&vfs_join(&repo.git_dir, DIR)).await?;
        Ok(0)
    }

    async fn check_resume(&self, repo: &Repo) -> Res<Mail> {
        let mail = self.mail(repo).await?;
        for (name, missing) in [
            ("final-commit", mail.message.is_empty()),
            (
                "author-script",
                mail.author.name.is_empty() && mail.author.email.is_empty(),
            ),
        ] {
            if missing {
                bail!(
                    "cannot resume: {}/{} does not exist.",
                    repo.show_git_dir(),
                    at(name)
                );
            }
        }
        Ok(mail)
    }

    async fn resolve(&mut self, repo: &Repo, allow_empty: bool) -> Res<i32> {
        let mail = self.check_resume(repo).await?;
        self.say(
            repo,
            format!("Applying: {}", mail.message.lines().next().unwrap_or("")),
        )
        .await?;
        let index = Index::load(repo).await?;
        let conflicts = index.has_conflicts();
        if !conflicts
            && repo
                .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
                .await?
                .is_empty()
        {
            if allow_empty && self.patch(repo).await?.is_empty() {
                repo.host
                    .out("No changes - recorded it as an empty commit.\n")
                    .await?;
            } else {
                repo.host
                    .out(
                        "No changes - did you forget to use 'git add'?\n\
                         If there is nothing left to stage, chances are that something else\n\
                         already introduced the same changes; you might want to skip this patch.\n",
                    )
                    .await?;
                return Err(self.needs_help(repo).await?);
            }
        }
        if conflicts {
            repo.host
                .out(
                    "You still have unmerged paths in your index.\n\
                     You should 'git add' each file with resolved conflicts to mark them as such.\n\
                     You might run `git rm` on a file to accept \"deleted by them\" for it.\n",
                )
                .await?;
            return Err(self.needs_help(repo).await?);
        }
        if self.wanted(repo).await? {
            self.commit(repo).await?;
        }
        self.advance(repo).await?;
        self.run(repo, false).await
    }
}

fn quoted_cr(text: Option<&str>) -> Res<QuotedCr> {
    match text {
        None => Ok(QuotedCr::Warn),
        Some(text) => QuotedCr::parse(text)
            .ok_or_else(|| GitError::error(129, format!("bad action '{text}' for '--quoted-cr'"))),
    }
}

async fn warn_cr(host: &Host, info: &Info) -> Res<()> {
    if info.quoted_cr {
        host.err("warning: quoted CRLF detected\n").await
    } else {
        Ok(())
    }
}

fn info_text(info: &Info) -> String {
    let mut out = String::new();
    if info.seen[0] {
        out.push_str(&format!("Author: {}\nEmail: {}\n", info.name, info.email));
    }
    if info.seen[1] {
        out.push_str(&format!("Subject: {}\n", info.subject));
    }
    if info.seen[2] {
        out.push_str(&format!("Date: {}\n", info.date));
    }
    out.push('\n');
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Mbox,
    Mboxrd,
    Stgit,
    StgitSeries,
    Hg,
}

/// Whether the text begins with the headers of a mail.
fn looks_like_mail(data: &[u8]) -> bool {
    for line in data.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return true;
        }
        if matches!(line[0], b' ' | b'\t') {
            continue;
        }
        match line.iter().position(|b| *b == b':') {
            Some(at) if at > 0 && line[..at].iter().all(|b| (33..=126).contains(b)) => {}
            _ => return false,
        }
    }
    true
}

fn detect(data: &[u8]) -> Option<Format> {
    let mut lines = data
        .split(|b| *b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .skip_while(|l| l.is_empty());
    let first = lines.next()?;
    if first.starts_with(b"From ") || first.starts_with(b"From: ") {
        return Some(Format::Mbox);
    }
    if first.starts_with(b"# This series applies on GIT commit") {
        return Some(Format::StgitSeries);
    }
    if first == b"# HG changeset patch" {
        return Some(Format::Hg);
    }
    let (second, third) = (
        lines.next().unwrap_or_default(),
        lines.next().unwrap_or_default(),
    );
    if second.is_empty()
        && [&b"From:"[..], b"Author:", b"Date:"]
            .iter()
            .any(|s| third.starts_with(s))
    {
        return Some(Format::Stgit);
    }
    looks_like_mail(data).then_some(Format::Mbox)
}

/// A patch of StGit as a mail.
fn from_stgit(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut titled = false;
    let mut lines = data.split_inclusive(|b| *b == b'\n');
    for line in lines.by_ref() {
        if is_blank_line(line) {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"Author:") {
            out.extend(b"From:");
            out.extend(rest);
        } else if line.starts_with(b"From") || line.starts_with(b"Date") {
            out.extend(line);
        } else if !titled {
            out.extend(b"Subject: ");
            out.extend(line);
            titled = true;
        } else {
            out.push(b'\n');
            out.extend(line);
            break;
        }
    }
    out.extend(lines.flatten());
    out
}

/// A patch of Mercurial as a mail.
fn from_hg(repo: &Repo, data: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    let mut lines = data.split_inclusive(|b| *b == b'\n');
    for line in lines.by_ref() {
        if let Some(who) = line.strip_prefix(b"# User ") {
            out.extend(b"From: ");
            out.extend(who);
        } else if let Some(date) = line.strip_prefix(b"# Date ") {
            let text = String::from_utf8_lossy(date);
            let (time, west) = text.trim_end().split_once(' ').ok_or("invalid Date line")?;
            let time: i64 = time.parse().map_err(|_| "invalid timestamp")?;
            let west: i64 = west.parse().map_err(|_| "invalid Date line")?;
            let rfc = crate::date::Format {
                style: crate::date::Style::Rfc,
                local: false,
            };
            let zone = -(west / 60).clamp(-1440, 1440) as i32;
            out.extend(format!("Date: {}\n", rfc.show(repo, time, zone)).bytes());
        } else if line.starts_with(b"# ") {
            continue;
        } else {
            out.push(b'\n');
            out.extend(line);
            break;
        }
    }
    out.extend(lines.flatten());
    Ok(out)
}

/// Contents of a path as the user wrote it.
async fn input(repo: &Repo, path: &str) -> Res<Option<Vec<u8>>> {
    if path == "-" {
        Ok(Some(repo.host.read_stdin().await?))
    } else {
        repo.host.read_opt(&repo.host.resolve(path)).await
    }
}

/// The mails of all inputs. `None` after an error was told.
async fn split(
    repo: &Repo,
    format: Option<&str>,
    paths: &[String],
    keep_cr: bool,
) -> Res<Option<Vec<Vec<u8>>>> {
    let host = &repo.host;
    let first = paths.first().map_or("-", String::as_str);
    let mut known: Option<Vec<u8>> = None;
    let format = match format {
        Some("mbox") => Format::Mbox,
        Some("mboxrd") => Format::Mboxrd,
        Some("stgit") => Format::Stgit,
        Some("stgit-series") => Format::StgitSeries,
        Some("hg") => Format::Hg,
        Some(other) => {
            return Err(GitError::error(
                129,
                format!("invalid value for '--patch-format': '{other}'"),
            ));
        }
        None if first == "-" || host.is_dir(&host.resolve(first)).await? => Format::Mbox,
        None => {
            let Some(data) = input(repo, first).await? else {
                bail!("could not open '{first}' for reading: No such file or directory");
            };
            let Some(format) = detect(&data) else {
                host.err("Patch format detection failed.\n").await?;
                return Err(GitError::silent(128));
            };
            known = Some(data);
            format
        }
    };
    let stdin = ["-".to_string()];
    let mut paths = if paths.is_empty() {
        stdin.to_vec()
    } else {
        paths.to_vec()
    };
    let mut out = Vec::new();
    if format == Format::StgitSeries {
        if paths.len() != 1 {
            host.err("error: Only one StGIT patch series can be applied at once\n")
                .await?;
            return Ok(None);
        }
        let data = known
            .take()
            .or(input(repo, first).await?)
            .unwrap_or_default();
        let dir = first
            .rsplit_once('/')
            .map_or(String::new(), |(dir, _)| format!("{dir}/"));
        paths = String::from_utf8_lossy(&data)
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|l| format!("{dir}{l}"))
            .collect();
    }
    for path in &paths {
        if matches!(format, Format::Mbox | Format::Mboxrd)
            && path != "-"
            && host.is_dir(&host.resolve(path)).await?
        {
            out.extend(maildir(host, path, keep_cr).await?);
            continue;
        }
        let data = match known.take() {
            Some(data) => data,
            None => match input(repo, path).await? {
                Some(data) => data,
                None => {
                    host.err(match format {
                        Format::Mbox | Format::Mboxrd => format!("fatal: cannot stat '{path}': No such file or directory\n"),
                        _ => format!("error: could not open '{path}' for reading: No such file or directory\n"),
                    })
                    .await?;
                    return Ok(None);
                }
            },
        };
        match format {
            Format::Mbox | Format::Mboxrd => {
                let options = SplitOptions {
                    keep_cr,
                    allow_bare: true,
                    mboxrd: format == Format::Mboxrd,
                };
                match split_mbox(&data, options) {
                    Some(list) => out.extend(list),
                    // Nothing on standard input is no error.
                    None if path == "-" => {}
                    None => {
                        host.err(format!("fatal: empty mbox: '{path}'\n")).await?;
                        return Ok(None);
                    }
                }
            }
            Format::Hg => match from_hg(repo, &data) {
                Ok(mail) => out.push(mail),
                Err(e) => {
                    host.err(format!(
                        "error: {e}\nerror: could not parse patch '{path}'\n"
                    ))
                    .await?;
                    return Ok(None);
                }
            },
            _ => out.push(from_stgit(&data)),
        }
    }
    Ok(Some(out))
}

/// Mails of a Maildir, in the order of the numbers in their names.
async fn maildir(host: &Host, path: &str, keep_cr: bool) -> Res<Vec<Vec<u8>>> {
    let dir = host.resolve(path);
    let mut names = Vec::new();
    for part in ["cur", "new"] {
        let sub = vfs_join(&dir, part);
        if host.is_dir(&sub).await? {
            names.extend(
                host.list(&sub)
                    .await?
                    .into_iter()
                    .map(|e| e.name)
                    .filter(|n| !n.starts_with('.'))
                    .map(|n| format!("{part}/{n}")),
            );
        }
    }
    let key = |name: &String| {
        let mut out: Vec<(u128, String)> = Vec::new();
        let base = &name[4..];
        let mut rest = base;
        while !rest.is_empty() {
            let text = rest
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(rest.len());
            let digits = rest[text..]
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len() - text);
            out.push((
                rest[text..text + digits].parse().unwrap_or(0),
                rest[..text].to_string(),
            ));
            rest = &rest[text + digits..];
        }
        out.into_iter().map(|(n, t)| (t, n)).collect::<Vec<_>>()
    };
    names.sort_by_cached_key(key);
    let mut out = Vec::new();
    for name in names {
        let data = host.read(&vfs_join(&dir, &name)).await?;
        // One file is one mail.
        let mut mail = Vec::with_capacity(data.len());
        for line in data.split_inclusive(|b| *b == b'\n') {
            match line.strip_suffix(b"\r\n") {
                Some(text) if !keep_cr => {
                    mail.extend_from_slice(text);
                    mail.push(b'\n');
                }
                _ => mail.extend_from_slice(line),
            }
        }
        out.push(mail);
    }
    Ok(out)
}

async fn begin(repo: &Repo, given: &Parsed) -> Res<Am> {
    let mut am = Am::new(repo, given);
    let paths: Vec<String> = given.args.clone();
    let keep_cr = given
        .flag("keep-cr")
        .or(repo.config.bool("am.keepcr"))
        .unwrap_or(false);
    let Some(mails) = split(repo, given.value("patch-format"), &paths, keep_cr).await? else {
        bail!("Failed to split patches.");
    };
    let dir = vfs_join(&repo.git_dir, DIR);
    repo.host.mkdirs(&dir).await?;
    drop_files(repo, &["REBASE_HEAD"]).await?;
    for (n, mail) in mails.iter().enumerate() {
        repo.host
            .write(&vfs_join(&dir, format!("{:04}", n + 1)), mail)
            .await?;
    }
    am.last = mails.len();
    let flag = |on: bool| if on { "t" } else { "f" };
    let head = repo.head().await?;
    let files = [
        ("threeway", flag(am.threeway).to_string()),
        ("quiet", flag(am.quiet).into()),
        ("sign", flag(am.signoff).into()),
        ("utf8", flag(am.utf8).into()),
        (
            "keep",
            match am.keep {
                Keep::Nothing => "f",
                Keep::Brackets => "b",
                Keep::All => "t",
            }
            .into(),
        ),
        ("messageid", flag(am.message_id).into()),
        ("scissors", am.scissors.map_or("", flag).into()),
        ("quoted-cr", am.quoted_cr.clone().unwrap_or_default()),
        (
            "apply-opt",
            am.apply.iter().map(|a| format!(" {}", sq(a))).collect(),
        ),
        ("applying", String::new()),
        ("abort-safety", head.map(|h| h.hex()).unwrap_or_default()),
        ("next", am.next.to_string()),
        ("last", am.last.to_string()),
    ];
    for (name, text) in files {
        let end = if text.is_empty() && name != "abort-safety" && name != "scissors" {
            ""
        } else {
            "\n"
        };
        put_file(repo, &at(name), &format!("{text}{end}")).await?;
    }
    match head {
        Some(head) => {
            repo.update_ref("ORIG_HEAD", head, Expect::Anything, "am")
                .await?;
        }
        None => drop_files(repo, &["ORIG_HEAD"]).await?,
    }
    Ok(am)
}

/// Put index and files back to `target`, and keep changes made elsewhere.
async fn go_back(repo: &Repo, target: Option<Oid>) -> Res<()> {
    let mut index = Index::load(repo).await?;
    let tree = match target {
        Some(oid) => repo.commit(&oid).await?.tree,
        None => repo.odb.write(crate::object::Kind::Tree, b"").await?,
    };
    let conflicts: Vec<String> = index.conflicts().keys().cloned().collect();
    let (mut write, mut remove) = (Vec::new(), Vec::new());
    for change in repo
        .diff_tree_index(Some(tree), &index, &Pathspec::default())
        .await?
    {
        let path = change.path().to_string();
        if !conflicts.contains(&path)
            && let Some(entry) = index.get(&path)
            && repo.work_stat(&path).await?.is_some()
            && repo.is_changed(&index, entry).await?
        {
            repo.host
                .err(format!(
                    "error: Entry '{path}' not uptodate. Cannot merge.\n"
                ))
                .await?;
            bail!("failed to clean index");
        }
        match change.old {
            Some(side) => write.push(side),
            None => remove.push(path),
        }
    }
    repo.apply_tree(&mut index, remove, write).await?;
    index.save(repo).await
}

pub(crate) async fn am(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("am", AM, args, Unknown::Error)?;
    let repo = &*repo;
    let host = &repo.host;
    if given.has("binary") {
        host.err("The -b/--binary option has been a no-op for long time, and\nit will be removed. Please do not use it anymore.\n").await?;
    }
    for name in ["gpg-sign", "rebasing"] {
        if given.has(name) {
            bail!("option '--{name}' is not supported");
        }
    }
    if let Some(value) = given.value("empty")
        && !["stop", "drop", "keep"].contains(&value)
    {
        return Err(GitError::error(
            129,
            format!("invalid value for '--empty': '{value}'"),
        ));
    }
    quoted_cr(given.value("quoted-cr"))?;
    let formats = ["mbox", "mboxrd", "stgit", "stgit-series", "hg"];
    for (name, known) in [
        ("patch-format", &formats[..]),
        ("show-current-patch", &["raw", "diff"]),
    ] {
        if let Some(value) = given.value(name).filter(|v| !known.contains(v)) {
            return Err(GitError::error(
                129,
                format!("invalid value for '--{name}': '{value}'"),
            ));
        }
    }
    const MODES: [&str; 8] = [
        "continue",
        "resolved",
        "skip",
        "abort",
        "quit",
        "show-current-patch",
        "retry",
        "allow-empty",
    ];
    given.exclusive(&MODES)?;
    let mode = given
        .last_of(&MODES)
        .map(|m| if m == "resolved" { "continue" } else { m });
    let dir = vfs_join(&repo.git_dir, DIR);
    let there = host.is_dir(&dir).await?;
    if there && host.exists(&vfs_join(&dir, "rebasing")).await? && mode.is_none() {
        bail!(
            "previous rebase directory {}/{DIR} still exists but mbox given.",
            repo.show_git_dir()
        );
    }
    let Some(mut am) = Am::load(repo).await? else {
        if there && matches!(mode, Some("abort" | "quit")) {
            host.remove_all(&dir).await?;
            return Ok(0);
        }
        if there {
            bail!(
                "Stray {}/{DIR} directory found.\nUse \"git am --abort\" to remove it.",
                repo.show_git_dir()
            );
        }
        if mode.is_some() {
            bail!("Resolve operation not in progress, we are not resuming.");
        }
        let mut am = begin(repo, &given).await?;
        if given.has("interactive") {
            am.ask = Some(host.read_stdin().await?);
        }
        return am.run(repo, false).await;
    };
    let Some(mode) = mode else {
        bail!(
            "previous rebase directory {}/{DIR} still exists but mbox given.",
            repo.show_git_dir()
        );
    };
    am.options(&given);
    if given.has("interactive") {
        am.ask = Some(host.read_stdin().await?);
    }
    if given.flag("signoff") == Some(true) && mode != "abort" && mode != "quit" {
        let mail = am.mail(repo).await?;
        put_file(repo, &at("final-commit"), &am.signed(repo, &mail.message)?).await?;
    }
    match mode {
        "retry" => am.run(repo, true).await,
        "continue" | "allow-empty" => am.resolve(repo, mode == "allow-empty").await,
        "skip" => {
            go_back(repo, repo.head().await?).await?;
            am.advance(repo).await?;
            am.run(repo, false).await
        }
        "show-current-patch" => {
            let raw = given.value("show-current-patch") != Some("diff");
            let path = if raw {
                am.mail_path(repo)
            } else {
                vfs_join(&dir, "patch")
            };
            let data = host.read(&path).await?;
            host.out(data).await?;
            Ok(0)
        }
        "quit" => {
            host.remove_all(&dir).await?;
            Ok(0)
        }
        _ => {
            let expect = file(repo, &at("abort-safety")).await?.unwrap_or_default();
            let head = repo.head().await?;
            let moved = file(repo, &at("dirtyindex")).await?.is_some();
            if moved || Oid::parse(expect.trim()) != head {
                if !moved {
                    host.err("warning: You seem to have moved HEAD since the last 'am' failure.\nNot rewinding to ORIG_HEAD\n").await?;
                }
                host.remove_all(&dir).await?;
                return Ok(0);
            }
            let old = repo.resolve_ref("ORIG_HEAD").await?;
            go_back(repo, old).await?;
            match old {
                Some(old) => {
                    if repo.head().await? != Some(old) || repo.branch().await?.is_some() {
                        repo.update_ref("HEAD", old, Expect::Anything, "am --abort")
                            .await?;
                    }
                }
                None => {
                    if let Some(branch) = repo.head_ref().await?
                        && head.is_some()
                    {
                        repo.delete_ref(&branch, Expect::Anything).await?;
                    }
                }
            }
            host.remove_all(&dir).await?;
            Ok(0)
        }
    }
}

// ---- the steps on their own ----

pub(crate) async fn mailinfo(
    host: &Host,
    config: &crate::config::Config,
    args: &[String],
) -> Res<i32> {
    const SPEC: &str = "k! b! m|message-id u! n! encoding= scissors inbody-headers quoted-cr=!";
    let given = parse("mailinfo", SPEC, args, Unknown::Error)?;
    let [message, patch] = &given.args[..] else {
        return Err(crate::args::usage("mailinfo", ""));
    };
    let options = InfoOptions {
        keep: match given.last_of(&["k", "b"]) {
            Some("k") => Keep::All,
            Some(_) => Keep::Brackets,
            None => Keep::Nothing,
        },
        message_id: given.has("message-id"),
        scissors: given
            .flag("scissors")
            .or(config.bool("mailinfo.scissors"))
            .unwrap_or(false),
        inbody: given.flag("inbody-headers") != Some(false),
        charset: match given.last_of(&["u", "n", "encoding"]) {
            Some("n") => None,
            Some("encoding") => given.value("encoding").map(str::to_string),
            _ => Some(config.get("i18n.commitencoding").unwrap_or("UTF-8").into()),
        },
        quoted_cr: quoted_cr(given.value("quoted-cr").or(config.get("mailinfo.quotedcr")))?,
    };
    let data = host.read_stdin().await?;
    let _room = host.lease(data.len() * 2)?;
    host.tick(data.len() as u64 / 64 + 1).await?;
    let info = match read_mail(&data, &options) {
        Ok(info) => info,
        Err(e) => return Err(GitError::error(1, e)),
    };
    warn_cr(host, &info).await?;
    host.write(&host.resolve(message), &info.message).await?;
    host.write(&host.resolve(patch), &info.patch).await?;
    host.out(info_text(&info)).await?;
    Ok(0)
}

pub(crate) async fn mailsplit(host: &Host, args: &[String]) -> Res<i32> {
    let mut options = SplitOptions::default();
    let (mut width, mut start, mut out) = (4usize, 0usize, None);
    let mut inputs: Vec<&String> = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let number = |text: &str| text.parse::<usize>().ok();
        match arg.as_str() {
            "-b" => options.allow_bare = true,
            "--keep-cr" => options.keep_cr = true,
            "--mboxrd" => options.mboxrd = true,
            "--" => {
                inputs.extend(args.by_ref());
            }
            a if a.starts_with("-d") => match number(&a[2..]).filter(|n| (3..=9).contains(n)) {
                Some(n) => width = n,
                None => return Err(crate::args::usage("mailsplit", "")),
            },
            a if a.starts_with("-f") => start = number(&a[2..]).unwrap_or(0),
            a if a.starts_with("-o") => out = Some(a[2..].to_string()),
            a if a.starts_with('-') && a.len() > 1 => bail!("unknown option: {a}"),
            _ => inputs.push(arg),
        }
    }
    let dash = "-".to_string();
    let dir = match (out, &mut inputs) {
        (Some(dir), inputs) => {
            if inputs.is_empty() {
                inputs.push(&dash);
            }
            dir
        }
        // The old way: the mailbox and then the directory.
        (None, inputs) => match inputs[..] {
            [dir] => {
                let dir = dir.clone();
                *inputs = vec![&dash];
                dir
            }
            [mbox, dir] => {
                let dir = dir.clone();
                *inputs = vec![mbox];
                dir
            }
            _ => return Err(crate::args::usage("mailsplit", "")),
        },
    };
    let mut count = start;
    for path in inputs {
        let list = if path != "-" && host.is_dir(&host.resolve(path)).await? {
            maildir(host, path, options.keep_cr).await?
        } else {
            let data = match path.as_str() {
                "-" => host.read_stdin().await?,
                _ => match host.read_opt(&host.resolve(path)).await? {
                    Some(data) => data,
                    None => {
                        return Err(GitError::error(
                            1,
                            format!("cannot stat '{path}': No such file or directory"),
                        ));
                    }
                },
            };
            match split_mbox(&data, options) {
                Some(list) => list,
                None if data.iter().all(u8::is_ascii_whitespace) => {
                    if path == "-" {
                        continue;
                    }
                    return Err(GitError::error(1, format!("empty mbox: '{path}'")));
                }
                None => {
                    host.err("corrupt mailbox\n").await?;
                    return Ok(1);
                }
            }
        };
        for mail in list {
            count += 1;
            let name = format!("{dir}/{count:0width$}");
            if host.exists(&host.resolve(&name)).await? {
                bail!("unable to create '{name}': File exists");
            }
            host.write(&host.resolve(&name), &mail).await?;
        }
    }
    host.out(format!("{}\n", count - start)).await?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_words() {
        let words = ["-p1", "--directory=a 'b' !c"];
        let text: String = words.iter().map(|w| format!(" {}", sq(w))).collect();
        assert_eq!(unquote_words(&text), words);
    }

    #[test]
    fn formats() {
        assert!(detect(b"\n\nFrom x\n") == Some(Format::Mbox));
        assert!(detect(b"# HG changeset patch\n# User a\n") == Some(Format::Hg));
        assert!(detect(b"title\n\nFrom: a <b>\n") == Some(Format::Stgit));
        assert!(detect(b"Subject: x\nX-Y: z\n\nhello") == Some(Format::Mbox));
        assert!(detect(b"diff --git a/a b/a\n").is_none());
    }
}
