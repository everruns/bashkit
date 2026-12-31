//! `config` and `var`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::args::{Parsed, Unknown, parse, usage};
use crate::config::{
    Config, Edit, Entry, Place, Scope, Source, canonical_key, edit, edit_section, expand,
    key_problem, missing_value, parse_bool, parse_int, parse_number,
};
use crate::error::{GitError, Res, bail};
use crate::host::Host;
use crate::object::sq;
use crate::pretty::color_code;
use crate::remote::Url;
use crate::repo::{Globals, Repo};

const FILES: &str = "global system local worktree f|file= blob=";
const TYPES: &str = "t|type= bool! int! bool-or-int! bool-or-str! path! expiry-date!";
const SHOWN: &str = "z|null name-only show-names show-origin show-scope";
/// The older form, with an option for what to do.
const ACTIONS: &str = "get! get-all! get-regexp! get-urlmatch! replace-all! add! unset! unset-all! \
    rename-section! remove-section! l|list! e|edit! get-color! get-colorbool!";

fn refuse(text: &str) -> GitError {
    GitError::error(129, text)
}

fn count(args: &[String], least: usize, most: usize) -> Res<()> {
    if (least..=most).contains(&args.len()) {
        return Ok(());
    }
    Err(refuse(&match least == most {
        true => format!("wrong number of arguments, should be {least}"),
        false => format!("wrong number of arguments, should be from {least} to {most}"),
    }))
}

/// Where values are read from and written to.
enum Where {
    /// All files that count here; changes go to the repository's.
    Everywhere,
    File {
        path: PathBuf,
        name: String,
        scope: Scope,
    },
    Stdin,
    Blob(String),
}

async fn place(host: &Host, repo: Option<&Repo>, given: &Parsed) -> Res<Where> {
    let file = given
        .value("file")
        .map(str::to_string)
        .or(host.var("GIT_CONFIG").map(str::to_string));
    let on = |name: &str| given.flag(name) == Some(true);
    let kinds = ["global", "system", "local", "worktree"]
        .iter()
        .filter(|k| on(k))
        .count();
    if kinds + usize::from(file.is_some()) + usize::from(given.value("blob").is_some()) > 1 {
        return Err(refuse("only one config file at a time"));
    }
    if repo.is_none() {
        for (option, used) in [
            ("local", on("local")),
            ("blob", given.value("blob").is_some()),
            ("worktree", on("worktree")),
        ] {
            if used {
                bail!("--{option} can only be used inside a git repository");
            }
        }
    }
    let at = |path: PathBuf, name: String, scope| Ok(Where::File { path, name, scope });
    if on("global") {
        let files = crate::config::global_files(host);
        let Some(last) = files.last() else {
            bail!("$HOME not set");
        };
        let mut file = last;
        if files.len() > 1 && !host.exists(last).await? && host.exists(&files[0]).await? {
            file = &files[0];
        }
        let name = host
            .var_set("GIT_CONFIG_GLOBAL")
            .map_or(file.display().to_string(), str::to_string);
        return at(file.clone(), name, Scope::Global);
    }
    if on("system") {
        let path = host
            .var_set("GIT_CONFIG_SYSTEM")
            .unwrap_or("/etc/gitconfig");
        return at(host.resolve(path), path.to_string(), Scope::System);
    }
    if let Some(repo) = repo {
        if on("worktree") {
            if repo.config.bool("extensions.worktreeconfig") == Some(true) {
                return at(
                    bashkit::vfs_join(&repo.git_dir, "config.worktree"),
                    repo.show_git_path("config.worktree"),
                    Scope::Worktree,
                );
            }
            let others = host
                .list(&bashkit::vfs_join(&repo.common_dir, "worktrees"))
                .await;
            if others.is_ok_and(|o| !o.is_empty()) {
                bail!(
                    "--worktree cannot be used with multiple working trees unless the config\n\
                     extension worktreeConfig is enabled. Please read \"CONFIGURATION FILE\"\n\
                     section in \"git help worktree\" for details"
                );
            }
        }
        if on("local") || on("worktree") {
            return at(
                bashkit::vfs_join(&repo.common_dir, "config"),
                repo.place.shown.clone(),
                Scope::Local,
            );
        }
    }
    if let Some(blob) = given.value("blob") {
        return Ok(Where::Blob(blob.into()));
    }
    Ok(match file {
        Some(file) if file == "-" => Where::Stdin,
        Some(file) => Where::File {
            path: host.resolve(&file),
            name: file,
            scope: Scope::Command,
        },
        None => Where::Everywhere,
    })
}

impl Where {
    async fn read(
        &self,
        host: &Host,
        repo: Option<&Repo>,
        globals: &Globals,
        given: &Parsed,
    ) -> Res<Option<Config>> {
        let includes = given
            .flag("includes")
            .unwrap_or(!matches!(self, Self::File { .. }));
        let around = repo.map(|r| &r.place);
        match self {
            Self::Everywhere if given.flag("includes") == Some(false) => {
                let mut all = Config::everything(host, around, &globals.config).await?;
                let files: Vec<String> = match around {
                    Some(Place { shown, .. }) => vec![shown.clone(), format!("{shown}.worktree")],
                    None => vec![],
                };
                let own = |name: &str| files.iter().any(|f| f == name) || name == "/etc/gitconfig";
                let global: Vec<String> = crate::config::global_files(host)
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                all.entries.retain(|e| match &e.from {
                    Source::File(name) => own(name) || global.contains(name),
                    _ => true,
                });
                Ok(Some(all))
            }
            Self::Everywhere => Ok(Some(match repo {
                Some(repo) => repo.config.clone(),
                None => Config::everything(host, None, &globals.config).await?,
            })),
            Self::File { path, name, scope } => {
                Config::one_file(host, around, path, name, *scope, includes).await
            }
            Self::Stdin => {
                let bytes = host.read_stdin().await?;
                Config::one_text(
                    host,
                    around,
                    &bytes,
                    Source::Stdin,
                    Scope::Command,
                    includes,
                )
                .await
                .map(Some)
            }
            Self::Blob(name) => {
                let Some(repo) = repo else {
                    bail!("not in a git directory")
                };
                let Some(oid) = repo.try_rev(name).await? else {
                    return Err(GitError::error(
                        128,
                        format!("unable to resolve config blob '{name}'"),
                    ));
                };
                let object = repo.odb.read(&oid).await?;
                if object.kind != crate::object::Kind::Blob {
                    return Err(GitError::error(
                        128,
                        format!("reference '{name}' does not point to a blob"),
                    ));
                }
                Config::one_text(
                    host,
                    around,
                    &object.data,
                    Source::Blob(name.clone()),
                    Scope::Command,
                    includes,
                )
                .await
                .map(Some)
            }
        }
    }

    /// The file that a change goes to.
    fn write(&self, repo: Option<&Repo>, doing: &str) -> Res<(PathBuf, String)> {
        match self {
            Self::File { path, name, .. } => Ok((path.clone(), name.clone())),
            Self::Stdin if doing == "editing" => bail!("editing stdin is not supported"),
            Self::Stdin => bail!("writing to stdin is not supported"),
            Self::Blob(_) if doing == "editing" => bail!("editing blobs is not supported"),
            Self::Blob(_) => bail!("writing config blobs is not supported"),
            Self::Everywhere => match repo {
                Some(repo) => Ok((
                    bashkit::vfs_join(&repo.common_dir, "config"),
                    repo.place.shown.clone(),
                )),
                None => bail!("not in a git directory"),
            },
        }
    }
}

/// The one kind of value that was asked for.
fn kind_of(given: &Parsed) -> Res<Option<&str>> {
    const KINDS: [&str; 6] = [
        "bool",
        "int",
        "bool-or-int",
        "bool-or-str",
        "path",
        "expiry-date",
    ];
    let mut kind: Option<&str> = None;
    for (name, value) in &given.given {
        let new = match (name.as_str(), value) {
            ("no-type", _) => {
                kind = None;
                continue;
            }
            ("type", Some(v)) if KINDS.contains(&v.as_str()) || v == "color" => v.as_str(),
            ("type", v) => bail!(
                "unrecognized --type argument, {}",
                v.as_deref().unwrap_or("")
            ),
            (n, _) if KINDS.contains(&n) => n,
            _ => continue,
        };
        if kind.is_some_and(|k| k != new) {
            return Err(refuse("only one type at a time"));
        }
        kind = Some(new);
    }
    Ok(kind)
}

struct Shown<'a> {
    host: &'a Host,
    kind: Option<&'a str>,
    keys: bool,
    names_only: bool,
    null: bool,
    origin: bool,
    scope: bool,
    /// Leave out what is not of the asked kind instead of an error.
    gently: bool,
}

impl Shown<'_> {
    fn color(&self, text: &str) -> Res<String> {
        color_code(text).ok_or_else(|| GitError::Exit {
            code: 128,
            message: format!("error: invalid color value: {text}\n"),
        })
    }

    async fn value(&self, e: &Entry) -> Res<Option<String>> {
        let key = &e.key;
        let text = e.value.as_deref().unwrap_or("");
        let need = || {
            e.value
                .as_deref()
                .ok_or_else(|| missing_value(key, &e.from, e.line))
        };
        let as_bool = || match &e.value {
            None => Some(true),
            Some(v) => parse_bool(v),
        };
        let number = |min: i64, max: i64| {
            parse_number(text)
                .and_then(|n| {
                    if (min..=max).contains(&n) {
                        Ok(n)
                    } else {
                        Err("out of range")
                    }
                })
                .map_err(|why| {
                    let place = match &e.from {
                        Source::CommandLine => String::new(),
                        from => format!(" {from}"),
                    };
                    GitError::fatal(format!(
                        "bad numeric config value '{text}' for '{key}'{place}: {why}"
                    ))
                })
        };
        Ok(Some(match self.kind {
            None => text.to_string(),
            Some("bool") => as_bool()
                .ok_or_else(|| {
                    GitError::fatal(format!("bad boolean config value '{text}' for '{key}'"))
                })?
                .to_string(),
            Some("int") => number(i64::MIN, i64::MAX)?.to_string(),
            Some("bool-or-int") => match (&e.value, parse_int(text)) {
                (Some(v), None) if parse_bool(v).is_none() => number(0, 0)?.to_string(),
                (Some(v), Some(_)) if !v.is_empty() => {
                    number(i32::MIN.into(), i32::MAX.into())?.to_string()
                }
                _ => as_bool().unwrap_or(true).to_string(),
            },
            Some("bool-or-str") => as_bool().map_or(text.to_string(), |b| b.to_string()),
            Some("path") => {
                let (optional, path) = match need()?.strip_prefix(":(optional)") {
                    Some(p) => (true, p),
                    None => (false, text),
                };
                let Some(full) = expand(self.host, path) else {
                    bail!("failed to expand user dir in: '{path}'");
                };
                if optional && !self.host.exists(&self.host.resolve(&full)).await? {
                    return Ok(None);
                }
                full
            }
            Some("expiry-date") => {
                let bad = || GitError::Exit {
                    code: 128,
                    message: format!("error: '{text}' for '{key}' is not a valid timestamp\n"),
                };
                match need()? {
                    "never" | "false" => "0".into(),
                    "all" | "now" => u64::MAX.to_string(),
                    text => crate::date::parse_careful(self.host, text)
                        .ok_or_else(bad)?
                        .to_string(),
                }
            }
            Some(_) => self.color(need()?)?,
        }))
    }

    async fn line(&self, e: &Entry) -> Res<Option<String>> {
        let mut out = String::new();
        let sep = if self.null { '\0' } else { '\t' };
        if self.scope {
            out.push_str(match e.scope {
                Scope::System => "system",
                Scope::Global => "global",
                Scope::Local => "local",
                Scope::Worktree => "worktree",
                Scope::Command => "command",
            });
            out.push(sep);
        }
        if self.origin {
            let quote = |name: &str| match self.null {
                true => name.to_string(),
                false => crate::object::quote(name, true),
            };
            out.push_str(&match &e.from {
                Source::File(name) => format!("file:{}", quote(name)),
                Source::Blob(name) => format!("blob:{}", quote(name)),
                Source::Stdin => "standard input:".into(),
                Source::CommandLine => "command line:".into(),
            });
            out.push(sep);
        }
        if self.keys {
            out.push_str(&e.key);
        }
        if !self.names_only {
            let value = match self.value(e).await {
                Ok(value) => value,
                Err(GitError::Exit { .. }) if self.gently => None,
                Err(e) => return Err(e),
            };
            let Some(value) = value else { return Ok(None) };
            if self.keys && (e.value.is_some() || self.kind.is_some()) {
                out.push(match (self.null, self.gently) {
                    (true, _) => '\n',
                    (false, true) => '=',
                    (false, false) => ' ',
                });
            }
            out.push_str(&value);
        }
        out.push(if self.null { '\0' } else { '\n' });
        Ok(Some(out))
    }

    async fn print(&self, entries: Vec<&Entry>) -> Res<()> {
        for e in entries {
            if let Some(line) = self.line(e).await? {
                self.host.out(line).await?;
            }
        }
        Ok(())
    }
}

fn pattern(text: &str) -> Res<regex::Regex> {
    regex::Regex::new(text).map_err(|_| GitError::error(6, format!("invalid pattern: {text}")))
}

type Matcher = Box<dyn Fn(&str) -> bool + Send + Sync>;

fn matcher(text: Option<&str>, fixed: bool) -> Res<Matcher> {
    Ok(match text {
        None => Box::new(|_| true),
        Some(text) if fixed => {
            let text = text.to_string();
            Box::new(move |v| v == text)
        }
        Some(text) => {
            let (not, text) = match text.strip_prefix('!') {
                Some(t) => (true, t),
                None => (false, text),
            };
            let r = pattern(text)?;
            Box::new(move |v| r.is_match(v) != not)
        }
    })
}

fn check_key(key: &str) -> Res<String> {
    canonical_key(key).ok_or_else(|| {
        let (code, text) = key_problem(key);
        GitError::error(code, text)
    })
}

/// `git config name=value`, which sets nothing.
fn no_value(arg: &str) -> GitError {
    let dot = arg.rfind('.').unwrap_or(0);
    let split = arg[dot..]
        .find('=')
        .map(|n| (&arg[..dot + n], &arg[dot + n + 1..]));
    let word = |t: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || "+,-./:=@_^".contains(c);
        if !t.is_empty() && t.chars().all(plain) {
            t.to_string()
        } else {
            sq(t)
        }
    };
    let text = match split {
        _ if canonical_key(arg).is_some() => {
            format!("error: missing value to set to the variable '{arg}'\n")
        }
        Some((key, value)) if canonical_key(key).is_some() => format!(
            "error: missing value to set to the variable '{arg}'\nhint: did you mean:\nhint:\nhint: \tgit config set {} {}\n",
            word(key),
            word(value)
        ),
        _ => format!("error: missing value to set to a variable with an invalid name '{arg}'\n"),
    };
    GitError::Exit {
        code: 129,
        message: text,
    }
}

/// The text of `--comment` as it goes behind a value.
fn comment(given: &Parsed) -> Res<String> {
    let Some(text) = given.value("comment") else {
        return Ok(String::new());
    };
    if text.contains('\n') {
        bail!("no multi-line comment allowed: '{text}'");
    }
    let start = text.trim_start_matches([' ', '\t']);
    Ok(match start.starts_with('#') {
        true if start.len() < text.len() => text.to_string(),
        true => format!(" {text}"),
        false => format!(" # {text}"),
    })
}

struct Change<'a> {
    key: &'a str,
    edit: Edit<'a>,
    pattern: Option<&'a str>,
    fixed: bool,
    comment: String,
    /// What to use instead, when there are several values.
    advice: Option<&'a str>,
}

async fn apply(host: &Host, file: (PathBuf, String), change: Change<'_>) -> Res<i32> {
    let (path, name) = file;
    let full = check_key(change.key)?;
    let fits = matcher(change.pattern, change.fixed)?;
    free(host, &path, &name).await?;
    let text = host.read_opt(&path).await?.unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    match edit(
        &text,
        &name,
        change.key,
        change.edit,
        &change.comment,
        &*fits,
    )? {
        Ok(new) => {
            replace(host, &path, &name, new.as_bytes()).await?;
            Ok(0)
        }
        Err(5) => Ok(5),
        Err(_) => {
            host.err(format!("warning: {full} has multiple values\n"))
                .await?;
            if let Some(advice) = change.advice {
                host.err(format!(
                    "error: cannot overwrite multiple values with a single value\n       {advice} to change {}.\n",
                    change.key
                ))
                .await?;
            }
            Ok(5)
        }
    }
}

/// A new value as it is stored.
async fn normal(host: &Host, kind: Option<&str>, key: &str, value: &str) -> Res<String> {
    let shown = Shown {
        host,
        kind,
        keys: false,
        names_only: false,
        null: false,
        origin: false,
        scope: false,
        gently: false,
    };
    match kind {
        None | Some("path" | "expiry-date") => return Ok(value.into()),
        Some("color") => {
            if color_code(value).is_none() {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: invalid color value: {value}\nfatal: cannot parse color '{value}'\n"
                    ),
                });
            }
            return Ok(value.into());
        }
        _ => {}
    }
    let entry = Entry {
        scope: Scope::Command,
        from: Source::CommandLine,
        line: 0,
        key: key.into(),
        value: Some(value.into()),
    };
    Ok(shown.value(&entry).await?.unwrap_or_default())
}

pub(crate) async fn config(
    host: &Arc<Host>,
    globals: &Globals,
    repo: Option<Repo>,
    args: &[String],
) -> Res<i32> {
    const VERBS: [&str; 7] = [
        "list",
        "get",
        "set",
        "unset",
        "rename-section",
        "remove-section",
        "edit",
    ];
    let repo = repo.as_ref();
    match args.first() {
        Some(verb) if VERBS.contains(&verb.as_str()) => {
            by_verb(host, globals, repo, verb, &args[1..]).await
        }
        _ => by_option(host, globals, repo, args).await,
    }
}

async fn by_verb(
    host: &Arc<Host>,
    globals: &Globals,
    repo: Option<&Repo>,
    verb: &str,
    args: &[String],
) -> Res<i32> {
    let more = match verb {
        "list" => format!("{SHOWN} {TYPES} includes"),
        "get" => format!("{SHOWN} {TYPES} all regexp value= fixed-value url= includes default="),
        "set" => format!("{TYPES} all value= fixed-value comment= append"),
        "unset" => "all value= fixed-value".into(),
        _ => String::new(),
    };
    let given = parse(
        "config",
        &format!("{FILES} {more}"),
        args,
        Unknown::StopAtArg,
    )?;
    let p = &given.args;
    let on = |name: &str| given.flag(name) == Some(true);
    let (value, url) = (given.value("value"), given.value("url"));
    match verb {
        "set" if p.len() == 1 => return Err(no_value(&p[0])),
        "set" | "rename-section" => count(p, 2, 2)?,
        "list" | "edit" => count(p, 0, 0)?,
        _ => count(p, 1, 1)?,
    }
    if on("fixed-value") && value.is_none() {
        bail!(
            "--fixed-value only applies with {}",
            if verb == "set" {
                "--value=<pattern>"
            } else {
                "'value-pattern'"
            }
        );
    }
    if verb == "set" && on("append") && value.is_some() {
        bail!("--append cannot be used with --value=<pattern>");
    }
    if given.value("default").is_some() && (on("all") || url.is_some()) {
        bail!("--default= cannot be used with --all or --url=");
    }
    if url.is_some() && (on("all") || on("regexp") || value.is_some()) {
        bail!("--url= cannot be used with --all, --regexp or --value");
    }
    let comment = comment(&given)?;
    let place = place(host, repo, &given).await?;
    let fixed = on("fixed-value");
    match verb {
        "list" => list(host, globals, repo, &given, &place).await,
        "get" => match url {
            Some(url) => by_url(host, globals, repo, &given, &place, &p[0], url).await,
            None if p[0].is_empty()
                && kind_of(&given)? == Some("color")
                && given.value("default").is_some() =>
            {
                color(
                    host,
                    globals,
                    repo,
                    &given,
                    &place,
                    "",
                    given.value("default"),
                )
                .await
            }
            None => {
                get(
                    host,
                    globals,
                    repo,
                    &given,
                    &place,
                    &p[0],
                    value,
                    on("all"),
                    on("regexp"),
                )
                .await
            }
        },
        "set" => {
            let file = place.write(repo, "writing")?;
            let new = normal(host, kind_of(&given)?, &p[0], &p[1]).await?;
            let edit = match (on("append"), on("all")) {
                (true, _) => Edit::Add(&new),
                (_, true) => Edit::ReplaceAll(&new),
                _ => Edit::Set(&new),
            };
            let advice = value
                .is_none()
                .then_some("Use --value=<pattern>, --append or --all");
            apply(
                host,
                file,
                Change {
                    key: &p[0],
                    edit,
                    pattern: value,
                    fixed,
                    comment,
                    advice,
                },
            )
            .await
        }
        "unset" => {
            let file = place.write(repo, "writing")?;
            let edit = if on("all") {
                Edit::UnsetAll
            } else {
                Edit::Unset
            };
            apply(
                host,
                file,
                Change {
                    key: &p[0],
                    edit,
                    pattern: value,
                    fixed,
                    comment,
                    advice: None,
                },
            )
            .await
        }
        "edit" => edit_file(host, repo, &place, on("global")).await,
        _ => section(host, repo, &place, &p[0], p.get(1).map(String::as_str)).await,
    }
}

async fn by_option(
    host: &Arc<Host>,
    globals: &Globals,
    repo: Option<&Repo>,
    args: &[String],
) -> Res<i32> {
    let spec = format!("{FILES} {ACTIONS} {SHOWN} {TYPES} default= comment= fixed-value includes");
    let given = parse("config", &spec, args, Unknown::StopAtArg)?;
    let p = &given.args;
    let actions: Vec<&str> = ACTIONS
        .split_whitespace()
        .map(|a| a.trim_end_matches('!'))
        .map(|a| a.split_once('|').map_or(a, |a| a.1))
        .collect();
    let mut chosen: Vec<&str> = given
        .given
        .iter()
        .map(|g| g.0.as_str())
        .filter(|n| actions.contains(n))
        .collect();
    chosen.dedup();
    if let [first, second, ..] = chosen[..] {
        return Err(refuse(&format!(
            "options '--{second}' and '--{first}' cannot be used together"
        )));
    }
    let place = place(host, repo, &given).await?;
    let kind = kind_of(&given)?;
    let action = chosen.first().copied();
    if matches!(action, Some("get-color" | "get-colorbool")) && kind.is_some() {
        return Err(refuse("--get-color and variable type are incoherent"));
    }
    let action = match (action, p.len()) {
        (Some(a), _) => a,
        (None, 1) if p[0].rsplit_once('.').is_some_and(|k| k.1.contains('=')) => {
            return Err(no_value(&p[0]));
        }
        (None, 1) => "get",
        (None, 2) => "set",
        (None, 3) => "set-all",
        _ => return Err(refuse("no action specified")),
    };
    let on = |name: &str| given.flag(name) == Some(true);
    if on("name-only") && !matches!(action, "list" | "get-regexp") {
        return Err(refuse(
            "--name-only is only applicable to --list or --get-regexp",
        ));
    }
    if on("show-origin") && !matches!(action, "get" | "get-all" | "get-regexp" | "list") {
        return Err(refuse(
            "--show-origin is only applicable to --get, --get-all, --get-regexp, and --list",
        ));
    }
    if given.value("default").is_some() && action != "get" {
        return Err(refuse("--default is only applicable to --get"));
    }
    let sets = matches!(action, "add" | "set" | "set-all" | "replace-all");
    if given.value("comment").is_some() && !sets {
        return Err(refuse(
            "--comment is only applicable to add/set/replace operations",
        ));
    }
    let fixed = on("fixed-value");
    let pattern = match action {
        "get" | "get-all" | "get-regexp" | "unset" | "unset-all" => p.get(1),
        "set-all" | "replace-all" => p.get(2),
        _ => None,
    }
    .map(String::as_str);
    if fixed && pattern.is_none() {
        return Err(refuse("--fixed-value only applies with 'value-pattern'"));
    }
    let comment = comment(&given)?;
    let writes = sets
        || matches!(
            action,
            "unset" | "unset-all" | "rename-section" | "remove-section"
        );
    if writes {
        place.write(repo, "writing")?;
    }
    match action {
        "list" | "edit" => count(p, 0, 0)?,
        "set" | "add" | "rename-section" | "get-urlmatch" => count(p, 2, 2)?,
        "set-all" | "replace-all" => count(p, 2, 3)?,
        "remove-section" => count(p, 1, 1)?,
        _ => count(p, 1, 2)?,
    }
    if sets {
        let new = normal(host, kind, &p[0], &p[1]).await?;
        let edit = match action {
            "add" => Edit::Add(&new),
            "replace-all" => Edit::ReplaceAll(&new),
            _ => Edit::Set(&new),
        };
        let advice = (action == "set").then_some("Use a regexp, --add or --replace-all");
        let change = Change {
            key: &p[0],
            edit,
            pattern,
            fixed,
            comment,
            advice,
        };
        return apply(host, place.write(repo, "writing")?, change).await;
    }
    match action {
        "list" => list(host, globals, repo, &given, &place).await,
        "edit" => edit_file(host, repo, &place, on("global")).await,
        "rename-section" => section(host, repo, &place, &p[0], Some(&p[1])).await,
        "remove-section" => section(host, repo, &place, &p[0], None).await,
        "unset" | "unset-all" => {
            let edit = if action == "unset" {
                Edit::Unset
            } else {
                Edit::UnsetAll
            };
            let change = Change {
                key: &p[0],
                edit,
                pattern,
                fixed,
                comment,
                advice: None,
            };
            apply(host, place.write(repo, "writing")?, change).await
        }
        "get-color" => {
            color(
                host,
                globals,
                repo,
                &given,
                &place,
                &p[0],
                p.get(1).map(String::as_str),
            )
            .await
        }
        "get-colorbool" => {
            let all = place
                .read(host, repo, globals, &given)
                .await?
                .unwrap_or_default();
            let slot = p[0].to_ascii_lowercase();
            let setting = all.get(&slot).or(if slot.starts_with("diff.") {
                all.get("diff.color")
            } else {
                None
            });
            let setting = setting.or(all.get("color.ui")).unwrap_or("auto");
            let terminal = match p.get(1) {
                Some(text) => parse_bool(text).ok_or_else(|| {
                    GitError::fatal(format!(
                        "bad boolean config value '{text}' for 'command line'"
                    ))
                })?,
                None => false,
            };
            let on = match setting.to_ascii_lowercase().as_str() {
                "always" => true,
                "never" => false,
                other => {
                    (other == "auto" || parse_bool(other).unwrap_or(true))
                        && terminal
                        && host.var("TERM") != Some("dumb")
                }
            };
            if p.len() == 2 {
                host.out(format!("{on}\n")).await?;
                return Ok(0);
            }
            Ok(i32::from(!on))
        }
        "get-urlmatch" => by_url(host, globals, repo, &given, &place, &p[0], &p[1]).await,
        "get-regexp" => {
            get(
                host, globals, repo, &given, &place, &p[0], pattern, true, true,
            )
            .await
        }
        _ => {
            get(
                host,
                globals,
                repo,
                &given,
                &place,
                &p[0],
                pattern,
                action == "get-all",
                false,
            )
            .await
        }
    }
}

fn shown<'a>(host: &'a Host, given: &'a Parsed) -> Res<Shown<'a>> {
    let on = |name: &str| given.flag(name) == Some(true);
    Ok(Shown {
        host,
        kind: kind_of(given)?,
        keys: on("show-names") || on("name-only"),
        names_only: on("name-only"),
        null: on("null"),
        origin: on("show-origin"),
        scope: on("show-scope"),
        gently: false,
    })
}

async fn list(
    host: &Host,
    globals: &Globals,
    repo: Option<&Repo>,
    given: &Parsed,
    place: &Where,
) -> Res<i32> {
    let mut shown = shown(host, given)?;
    (shown.keys, shown.gently) = (true, true);
    let Some(all) = place.read(host, repo, globals, given).await? else {
        let Where::File { name, .. } = place else {
            return Ok(0);
        };
        bail!("unable to read config file '{name}': No such file or directory");
    };
    shown.print(all.entries.iter().collect()).await?;
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
async fn get(
    host: &Host,
    globals: &Globals,
    repo: Option<&Repo>,
    given: &Parsed,
    place: &Where,
    name: &str,
    value: Option<&str>,
    every: bool,
    by_regex: bool,
) -> Res<i32> {
    let mut shown = shown(host, given)?;
    shown.keys |= given.has("get-regexp");
    let fits_name: Matcher = if by_regex {
        // The parts without regard to case are folded.
        let first = name.find('.').unwrap_or(name.len());
        let last = name.rfind('.').map_or(0, |n| n + 1);
        let folded = format!(
            "{}{}{}",
            name[..first].to_ascii_lowercase(),
            &name[first..last.max(first)],
            name[last.max(first)..].to_ascii_lowercase()
        );
        let r = regex::Regex::new(&folded)
            .map_err(|_| GitError::error(6, format!("invalid key pattern: {name}")))?;
        Box::new(move |k| r.is_match(k))
    } else {
        let key = check_key(name)?;
        Box::new(move |k| k == key)
    };
    let fits = matcher(value, given.flag("fixed-value") == Some(true))?;
    let all = place
        .read(host, repo, globals, given)
        .await?
        .unwrap_or_default();
    let mut lines = Vec::new();
    for e in all
        .entries
        .iter()
        .filter(|e| fits_name(&e.key) && fits(e.value.as_deref().unwrap_or("")))
    {
        lines.extend(shown.line(e).await?);
    }
    if lines.is_empty()
        && let Some(default) = given.value("default")
    {
        let entry = Entry {
            scope: Scope::Command,
            from: Source::CommandLine,
            line: 0,
            key: name.into(),
            value: Some(default.into()),
        };
        let line = shown.line(&entry).await.map_err(|e| match e {
            GitError::Exit { message, .. } if message.starts_with("error:") => GitError::Exit {
                code: 128,
                message: format!(
                    "{message}fatal: failed to format default config value: {default}\n"
                ),
            },
            e => e,
        })?;
        lines.extend(line);
    }
    if lines.is_empty() {
        return Ok(1);
    }
    let from = if every { 0 } else { lines.len() - 1 };
    for line in &lines[from..] {
        host.out(line).await?;
    }
    Ok(0)
}

async fn color(
    host: &Host,
    globals: &Globals,
    repo: Option<&Repo>,
    given: &Parsed,
    place: &Where,
    slot: &str,
    default: Option<&str>,
) -> Res<i32> {
    let all = place
        .read(host, repo, globals, given)
        .await?
        .unwrap_or_default();
    let mut found = None;
    for e in all
        .entries
        .iter()
        .filter(|e| e.key.eq_ignore_ascii_case(slot))
    {
        let text = e
            .value
            .as_deref()
            .ok_or_else(|| missing_value(&e.key, &e.from, e.line))?;
        found = Some(color_code(text).ok_or_else(|| {
            let GitError::Exit { message, .. } = missing_value(&e.key, &e.from, e.line) else {
                return GitError::silent(128);
            };
            let place = message.split_once('\n').map_or("", |m| m.1).to_string();
            GitError::Exit {
                code: 128,
                message: format!("error: invalid color value: {text}\n{place}"),
            }
        })?);
    }
    let code = match (found, default) {
        (Some(code), _) => code,
        (None, None) => String::new(),
        (None, Some(text)) => color_code(text).ok_or_else(|| GitError::Exit {
            code: 255,
            message: format!(
                "error: invalid color value: {text}\nerror: unable to parse default color value\n"
            ),
        })?,
    };
    host.out(code).await?;
    Ok(0)
}

/// The settings of `section.<url>.name` that suit a URL best.
async fn by_url(
    host: &Host,
    globals: &Globals,
    repo: Option<&Repo>,
    given: &Parsed,
    place: &Where,
    var: &str,
    url: &str,
) -> Res<i32> {
    let url = Url::parse(url, false).map_err(GitError::fatal)?;
    let var = var.to_ascii_lowercase();
    let (section, name) = match var.split_once('.') {
        Some((s, n)) => (s, Some(n)),
        None => (var.as_str(), None),
    };
    let mut shown = shown(host, given)?;
    shown.keys = name.is_none();
    let all = place
        .read(host, repo, globals, given)
        .await?
        .unwrap_or_default();
    let mut best = std::collections::BTreeMap::new();
    for e in &all.entries {
        let Some(rest) = e
            .key
            .strip_prefix(section)
            .and_then(|k| k.strip_prefix('.'))
        else {
            continue;
        };
        let (rank, key) = match rest.rsplit_once('.') {
            Some((pattern, key)) => {
                match Url::parse(pattern, true).ok().and_then(|p| p.suits(&url)) {
                    Some(rank) => (rank, key),
                    None => continue,
                }
            }
            None => ((0, 0, false), rest),
        };
        if name.is_some_and(|n| n != key) {
            continue;
        }
        let entry = Entry {
            key: format!("{section}.{key}"),
            ..e.clone()
        };
        match best.entry(key.to_string()) {
            std::collections::btree_map::Entry::Occupied(mut old) => {
                let (old_rank, _): &(_, Entry) = old.get();
                if rank >= *old_rank {
                    old.insert((rank, entry));
                }
            }
            std::collections::btree_map::Entry::Vacant(new) => {
                new.insert((rank, entry));
            }
        }
    }
    shown.print(best.values().map(|b| &b.1).collect()).await?;
    Ok(i32::from(best.is_empty()))
}

async fn edit_file(host: &Arc<Host>, repo: Option<&Repo>, place: &Where, global: bool) -> Res<i32> {
    let (path, _) = place.write(repo, "editing")?;
    if global && !host.exists(&path).await? {
        let who = repo.and_then(|r| r.ident("author").ok());
        let (mark, name, email) = match &who {
            Some(w) => ("#", w.name.as_str(), w.email.as_str()),
            None => ("#", "", ""),
        };
        host.write(
            &path,
            format!(
                "# This is Git's per-user configuration file.\n[user]\n# Please adapt and uncomment the following lines:\n\
                 {mark}\tname = {name}\n{mark}\temail = {email}\n"
            )
            .as_bytes(),
        )
        .await?;
    }
    host.edit_with(repo, &path).await?;
    Ok(0)
}

async fn section(
    host: &Host,
    repo: Option<&Repo>,
    place: &Where,
    old: &str,
    new: Option<&str>,
) -> Res<i32> {
    let (path, name) = place.write(repo, "writing")?;
    if let Some(new) = new {
        let word = new.split_once('.').map_or(new, |n| n.0);
        if word.is_empty()
            || !word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            || new.contains('\n')
        {
            return Err(GitError::error(255, format!("invalid section name: {new}")));
        }
    }
    free(host, &path, &name).await?;
    let text = host.read_opt(&path).await?.unwrap_or_default();
    let Some(new) = edit_section(&String::from_utf8_lossy(&text), &name, old, new)? else {
        bail!("no such section: {old}");
    };
    replace(host, &path, &name, new.as_bytes()).await?;
    Ok(0)
}

/// The value of a variable of `git var`.
fn logical(host: &Host, repo: &Repo, name: &str) -> Res<Option<String>> {
    let config = &repo.config;
    let editor = || {
        host.var("GIT_EDITOR")
            .or(config.get("core.editor"))
            .or(host.var_set("VISUAL"))
            .or(host.var_set("EDITOR"))
            .unwrap_or("vi")
    };
    let person = |kind: &str, what: &str| -> Res<String> {
        let who = repo.ident(kind)?;
        Ok(match what {
            "NAME" => who.name,
            "EMAIL" => who.email,
            "DATE" => {
                let all = who.to_string();
                all.rsplit_once("> ").map_or("", |a| a.1).to_string()
            }
            _ => who.to_string(),
        })
    };
    if let Some(what) = name.strip_prefix("GIT_AUTHOR_")
        && ["IDENT", "NAME", "EMAIL", "DATE"].contains(&what)
    {
        return person("author", what).map(Some);
    }
    if let Some(what) = name.strip_prefix("GIT_COMMITTER_")
        && ["IDENT", "NAME", "EMAIL", "DATE"].contains(&what)
    {
        return person("committer", what).map(Some);
    }
    let value = match name {
        "GIT_EDITOR" => editor(),
        "GIT_SEQUENCE_EDITOR" => host
            .var("GIT_SEQUENCE_EDITOR")
            .or(config.get("sequence.editor"))
            .unwrap_or_else(editor),
        "GIT_PAGER" => host
            .var("GIT_PAGER")
            .or(config.get("core.pager"))
            .or(host.var_set("PAGER"))
            .unwrap_or("less"),
        "GIT_DEFAULT_BRANCH" => config.get("init.defaultbranch").unwrap_or("master"),
        "GIT_COMMENT_STRING" => return Ok(Some(super::commit::comment_char(repo))),
        "GIT_SHELL_PATH" => "/bin/sh",
        _ => return Ok(None),
    };
    Ok(Some(value.to_string()))
}

pub(crate) async fn var(
    host: &Arc<Host>,
    globals: &Globals,
    repo: Option<Repo>,
    args: &[String],
) -> Res<i32> {
    let Some(name) = args.first() else {
        return Err(usage("var", ""));
    };
    let Some(repo) = repo else {
        let _ = globals;
        bail!("not a git repository (or any of the parent directories): .git");
    };
    if name == "-l" {
        for entry in &repo.config.entries {
            let line = match &entry.value {
                Some(value) => format!("{}={value}\n", entry.key),
                None => format!("{}\n", entry.key),
            };
            host.out(line).await?;
        }
        for name in [
            "GIT_COMMITTER_IDENT",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_COMMITTER_DATE",
            "GIT_AUTHOR_IDENT",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_AUTHOR_DATE",
            "GIT_EDITOR",
            "GIT_SEQUENCE_EDITOR",
            "GIT_PAGER",
            "GIT_DEFAULT_BRANCH",
            "GIT_COMMENT_STRING",
            "GIT_SHELL_PATH",
        ] {
            // Without an identity there is none to list.
            match logical(host, &repo, name) {
                Ok(Some(value)) => host.out(format!("{name}={value}\n")).await?,
                Err(e) if !e.is_recoverable() => return Err(e),
                _ => {}
            }
        }
        return Ok(0);
    }
    let Some(value) = logical(host, &repo, name)? else {
        return Err(usage("var", ""));
    };
    host.out(format!("{value}\n")).await?;
    Ok(0)
}

// ---- settings that other commands write ----

async fn free(host: &Host, path: &Path, shown: &str) -> Res<()> {
    if host
        .exists(&crate::host::with_suffix(path, ".lock"))
        .await?
    {
        return Err(GitError::error(
            255,
            format!("could not lock config file {shown}: File exists"),
        ));
    }
    let above = path.parent().unwrap_or(Path::new("/"));
    if !host.is_dir(above).await? {
        return Err(GitError::error(
            255,
            format!("could not lock config file {shown}: No such file or directory"),
        ));
    }
    Ok(())
}

/// Write a configuration file under its lock. A symlink stays one.
async fn replace(host: &Host, path: &Path, shown: &str, content: &[u8]) -> Res<()> {
    free(host, path, shown).await?;
    let mut path = path.to_path_buf();
    for _ in 0..5 {
        match host.fs.read_link(&path).await {
            Ok(target) => {
                path = crate::host::resolve(
                    path.parent().unwrap_or(Path::new("/")),
                    &target.to_string_lossy(),
                )
            }
            Err(_) => break,
        }
    }
    let mode = host.lstat(&path).await?.map(|m| m.mode);
    host.replace_locked(&path, content).await?;
    if let Some(mode) = mode {
        host.fs.chmod(&path, mode & 0o7777).await?;
    }
    Ok(())
}

async fn change(repo: &Repo, f: impl FnOnce(&str, &str) -> Res<Option<String>>) -> Res<bool> {
    let path = bashkit::vfs_join(&repo.common_dir, "config");
    let shown = repo.place.shown.clone();
    let text =
        String::from_utf8_lossy(&repo.host.read_opt(&path).await?.unwrap_or_default()).into_owned();
    let Some(new) = f(&text, &path.display().to_string())? else {
        return Ok(false);
    };
    replace(&repo.host, &path, &shown, new.as_bytes()).await?;
    Ok(true)
}

/// Set or remove a value in the repository's configuration.
pub(crate) async fn store(repo: &mut Repo, key: &str, value: Option<&str>) -> Res<()> {
    let what = |text: &str, file: &str| {
        let change = match value {
            Some(value) => Edit::ReplaceAll(value),
            None => Edit::UnsetAll,
        };
        Ok(edit(text, file, key, change, "", &|_| true)?.ok())
    };
    change(repo, what).await?;
    let folded = canonical_key(key).unwrap_or(key.into());
    repo.config
        .entries
        .retain(|e| e.key != folded || e.scope != Scope::Local);
    if let Some(value) = value {
        repo.config.entries.push(Entry {
            scope: Scope::Local,
            from: Source::File(".git/config".into()),
            line: 0,
            key: folded,
            value: Some(value.into()),
        });
    }
    Ok(())
}

/// Add one more value.
pub(crate) async fn store_more(repo: &mut Repo, key: &str, value: &str) -> Res<()> {
    change(repo, |text, file| {
        Ok(edit(text, file, key, Edit::Add(value), "", &|_| true)?.ok())
    })
    .await?;
    repo.config.entries.push(Entry {
        scope: Scope::Local,
        from: Source::File(".git/config".into()),
        line: 0,
        key: canonical_key(key).unwrap_or(key.into()),
        value: Some(value.into()),
    });
    Ok(())
}

/// Copy a section under another name, each part behind its original.
pub(crate) async fn copy_section(repo: &mut Repo, old: &str, new: &str) -> Res<()> {
    change(repo, |text, file| {
        crate::config::copy_section(text, file, old, new)
    })
    .await?;
    let start = format!("{old}.");
    let copies: Vec<_> = repo
        .config
        .entries
        .iter()
        .filter(|e| e.scope == Scope::Local)
        .filter_map(|e| {
            Some(crate::config::Entry {
                key: format!("{new}.{}", e.key.strip_prefix(&start)?),
                ..e.clone()
            })
        })
        .collect();
    repo.config.entries.extend(copies);
    Ok(())
}

/// Rename a section, or remove it.
pub(crate) async fn move_section(repo: &mut Repo, old: &str, new: Option<&str>) -> Res<bool> {
    let done = change(repo, |text, file| {
        crate::config::edit_section(text, file, old, new)
    })
    .await?;
    let start = format!("{old}.");
    let mut entries = std::mem::take(&mut repo.config.entries);
    entries.retain_mut(|e| match (e.key.strip_prefix(&start), new) {
        (Some(rest), Some(new)) => {
            e.key = format!("{new}.{rest}");
            true
        }
        (found, _) => found.is_none(),
    });
    repo.config.entries = entries;
    Ok(done)
}
