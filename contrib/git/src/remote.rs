//! Remotes as the configuration describes them.

use crate::config::Config;
use crate::error::{Res, bail};
use crate::hash::Oid;
use crate::refs::valid_name;
use crate::repo::Repo;

/// The object ids, tags and branches a short name can stand for, best first.
const RULES: [(&str, &str); 6] = [
    ("", ""),
    ("refs/", ""),
    ("refs/tags/", ""),
    ("refs/heads/", ""),
    ("refs/remotes/", ""),
    ("refs/remotes/", "/HEAD"),
];

/// The full names that `name` can stand for on the other side.
pub(crate) fn full_names(name: &str) -> impl Iterator<Item = String> {
    RULES.iter().map(move |(a, b)| format!("{a}{name}{b}"))
}

pub(crate) fn stands_for(name: &str, full: &str) -> bool {
    RULES
        .iter()
        .any(|(a, b)| full.strip_prefix(a).and_then(|f| f.strip_suffix(b)) == Some(name))
}

/// `+refs/heads/*:refs/remotes/origin/*`
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refspec {
    pub(crate) force: bool,
    /// `^refs/heads/x`
    pub(crate) negative: bool,
    pub(crate) src: String,
    /// `None`: there was no colon.
    pub(crate) dst: Option<String>,
}

impl Refspec {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (force, text) = match text.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (negative, text) = match text.strip_prefix('^') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (src, dst) = match text.split_once(':') {
            Some((src, dst)) => (src, Some(dst.to_string())),
            None => (text, None),
        };
        let stars = |t: &str| t.matches('*').count();
        if stars(src) > 1
            || dst.as_ref().is_some_and(|d| stars(d) != stars(src))
            || (negative && dst.is_some())
        {
            return None;
        }
        Some(Self {
            force,
            negative,
            src: src.into(),
            dst,
        })
    }

    pub(crate) fn is_pattern(&self) -> bool {
        self.src.contains('*')
    }

    /// What `*` stands for, when the name matches.
    fn star<'a>(pattern: &str, name: &'a str) -> Option<&'a str> {
        match pattern.split_once('*') {
            None => (pattern == name).then_some(""),
            Some((head, tail)) => name
                .strip_prefix(head)
                .and_then(|n| n.strip_suffix(tail))
                .filter(|_| name.len() >= head.len() + tail.len()),
        }
    }

    pub(crate) fn matches(&self, name: &str) -> bool {
        Self::star(&self.src, name).is_some()
    }

    /// The name on the other end of the spec.
    pub(crate) fn map(&self, name: &str) -> Option<String> {
        let star = Self::star(&self.src, name).filter(|_| !self.negative)?;
        let dst = self.dst.as_ref().filter(|d| !d.is_empty())?;
        Some(dst.replacen('*', star, 1))
    }

    /// The name at the source of what `name` holds.
    pub(crate) fn map_back(&self, name: &str) -> Option<String> {
        let star = Self::star(self.dst.as_ref()?, name).filter(|_| !self.negative)?;
        Some(self.src.replacen('*', star, 1))
    }
}

impl Refspec {
    /// One for `fetch`.
    pub(crate) fn for_fetch(text: &str) -> Res<Self> {
        let named = |n: &str| n.is_empty() || valid_name(&n.replacen('*', "x", 1));
        match Self::parse(text) {
            Some(mut spec)
                if (named(&spec.src) || spec.src == "@")
                    && spec.dst.as_deref().is_none_or(named)
                    && !(spec.negative
                        && (spec.src.is_empty() || Oid::parse(&spec.src).is_some())) =>
            {
                if spec.src == "@" {
                    spec.src = "HEAD".into();
                }
                Ok(spec)
            }
            _ => bail!("invalid refspec '{text}'"),
        }
    }

    /// One for `push`: the source can be any expression for an object.
    pub(crate) fn for_push(text: &str) -> Res<Self> {
        let named = |n: &str| valid_name(&n.replacen('*', "x", 1));
        match Self::parse(text) {
            Some(mut spec)
                if match &spec.dst {
                    // `:` alone pushes branches that both sides have.
                    Some(dst) if dst.is_empty() => spec.src.is_empty(),
                    Some(dst) => named(dst),
                    None => named(&spec.src),
                } =>
            {
                if spec.src == "@" {
                    spec.src = "HEAD".into();
                }
                Ok(spec)
            }
            _ => bail!("invalid refspec '{text}'"),
        }
    }

    pub(crate) fn is_matching(&self) -> bool {
        self.src.is_empty() && self.dst.as_deref() == Some("")
    }
}

/// `[remote "name"]`, or a remote that is only a URL.
#[derive(Clone, Debug)]
pub(crate) struct Remote {
    pub(crate) name: String,
    pub(crate) configured: bool,
    pub(crate) urls: Vec<String>,
    push_urls: Vec<String>,
    pub(crate) fetch: Vec<Refspec>,
    pub(crate) push: Vec<Refspec>,
    pub(crate) mirror: bool,
}

/// `url.<base>.insteadOf`: the longest match wins.
fn rewrite(config: &Config, url: &str, key: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for base in config.subsections("url") {
        for start in config.all(&format!("url.{base}.{key}")) {
            if let Some(rest) = url.strip_prefix(start)
                && best.as_ref().is_none_or(|b| start.len() > b.0)
            {
                best = Some((start.len(), format!("{base}{rest}")));
            }
        }
    }
    best.map(|b| b.1)
}

/// The values of a list, where an empty one drops those before it.
fn list(config: &Config, key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in config.all(key) {
        match value {
            "" => out.clear(),
            value => out.push(value.into()),
        }
    }
    out
}

impl Remote {
    pub(crate) fn get(config: &Config, name: &str) -> Res<Self> {
        let key = |k: &str| format!("remote.{name}.{k}");
        let configured = config.subsections("remote").iter().any(|r| r == name);
        let mut urls = list(config, &key("url"));
        if urls.is_empty() {
            urls.push(name.into());
        }
        let own_push = list(config, &key("pushurl"));
        let push_urls = match own_push.is_empty() {
            true => {
                let changed: Vec<Option<String>> = urls
                    .iter()
                    .map(|u| rewrite(config, u, "pushinsteadof"))
                    .collect();
                match changed.iter().any(Option::is_some) {
                    true => changed.into_iter().flatten().collect(),
                    false => Vec::new(),
                }
            }
            false => own_push
                .into_iter()
                .map(|u| rewrite(config, &u, "insteadof").unwrap_or(u))
                .collect(),
        };
        let mut fetch = Vec::new();
        for spec in list(config, &key("fetch")) {
            fetch.push(Refspec::for_fetch(&spec)?);
        }
        let mut push = Vec::new();
        for spec in list(config, &key("push")) {
            push.push(Refspec::for_push(&spec)?);
        }
        Ok(Self {
            name: name.into(),
            configured,
            urls: urls
                .into_iter()
                .map(|u| rewrite(config, &u, "insteadof").unwrap_or(u))
                .collect(),
            push_urls,
            fetch,
            push,
            mirror: config.bool(&key("mirror")) == Some(true),
        })
    }

    pub(crate) fn push_urls(&self) -> &[String] {
        if self.push_urls.is_empty() {
            &self.urls
        } else {
            &self.push_urls
        }
    }

    /// Where a reference of this remote is kept here.
    pub(crate) fn tracking(&self, name: &str) -> Option<String> {
        if self.fetch.iter().any(|s| s.negative && s.matches(name)) {
            return None;
        }
        self.fetch.iter().find_map(|s| s.map(name))
    }

    /// What the reference `name` here follows.
    pub(crate) fn tracked_by(&self, name: &str) -> Option<String> {
        self.fetch.iter().find_map(|s| s.map_back(name))
    }
}

impl Repo {
    /// The remote for commands that name none.
    pub(crate) async fn default_remote(&self, push: bool) -> Res<String> {
        let branch = self.branch().await?;
        let of_branch = |key: &str| {
            let branch = branch.as_ref()?;
            self.config
                .get(&format!("branch.{branch}.{key}"))
                .map(str::to_string)
        };
        if push
            && let Some(name) = of_branch("pushremote")
                .or(self.config.get("remote.pushdefault").map(str::to_string))
        {
            return Ok(name);
        }
        if let Some(name) = of_branch("remote") {
            return Ok(name);
        }
        Ok(match &self.config.subsections("remote")[..] {
            [one] => one.clone(),
            _ => "origin".into(),
        })
    }
}

/// A URL without the name and password in it.
pub(crate) fn shown_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.into();
    };
    let host = rest.split('/').next().unwrap_or(rest);
    match host.rsplit_once('@') {
        Some((user, _)) => format!("{scheme}://{}", &rest[user.len() + 1..]),
        None => url.into(),
    }
}

/// A URL in the form that `http.<url>.*` settings are compared in.
pub(crate) struct Url {
    scheme: String,
    user: Option<String>,
    host: String,
    port: String,
    path: String,
}

impl Url {
    /// `globs`: labels of the host may be `*`.
    pub(crate) fn parse(text: &str, globs: bool) -> Result<Self, &'static str> {
        let bad_scheme = "invalid URL scheme name or missing '://' suffix";
        let (scheme, rest) = text.split_once("://").ok_or(bad_scheme)?;
        let plain = |c: char| c.is_ascii_alphanumeric() || "+.-".contains(c);
        if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(plain) {
            return Err(bad_scheme);
        }
        let scheme = scheme.to_ascii_lowercase();
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (server, tail) = rest.split_at(end);
        let (login, server) = match server.split_once('@') {
            Some((l, s)) => (Some(l), s),
            None => (None, server),
        };
        let user = match login {
            Some(l) => {
                let all = normal_escapes(l)?;
                Some(all.split(':').next().unwrap_or("").to_string()).filter(|u| !u.is_empty())
            }
            None => None,
        };
        let (host, port) = match server.rfind(':').filter(|n| !server[*n..].contains(']')) {
            Some(n) => (&server[..n], Some(&server[n + 1..])),
            None => (server, None),
        };
        if host.is_empty() && scheme != "file" {
            return Err("missing host and scheme is not 'file:'");
        }
        if host.is_empty() && port.is_some_and(|p| !p.is_empty()) {
            return Err("a 'file:' URL may not have a port number");
        }
        if !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_[:]".contains(c) || globs && c == '*')
        {
            return Err("invalid characters in host name");
        }
        let port = match port {
            None | Some("") => String::new(),
            Some(p) => {
                let digits = p.trim_start_matches('0');
                match (scheme.as_str(), digits) {
                    ("http", "80") | ("https", "443") => String::new(),
                    _ => match digits.parse::<u16>() {
                        Ok(n) if digits.bytes().all(|b| b.is_ascii_digit()) => n.to_string(),
                        _ => return Err("invalid port number"),
                    },
                }
            }
        };
        let cut = tail.find(['?', '#']).unwrap_or(tail.len());
        let (path, more) = tail.split_at(cut);
        let mut parts: Vec<String> = Vec::new();
        let segments: Vec<&str> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
        for (n, segment) in segments.iter().enumerate() {
            let last = n + 1 == segments.len();
            match normal_escapes(segment)?.as_str() {
                "." if last => parts.push(String::new()),
                "." => {}
                ".." => {
                    parts.pop().ok_or("invalid '..' path segment")?;
                    if last {
                        parts.push(String::new());
                    }
                }
                other => parts.push(other.to_string()),
            }
        }
        Ok(Self {
            scheme,
            user,
            host: host.to_ascii_lowercase(),
            port,
            path: format!("/{}{}", parts.join("/"), normal_escapes(more)?),
        })
    }

    /// How well this pattern suits a URL: length of the host and of the path,
    /// and whether it names the user.
    pub(crate) fn suits(&self, url: &Self) -> Option<(usize, usize, bool)> {
        if self.scheme != url.scheme
            || self.port != url.port
            || self.user.is_some() && self.user != url.user
        {
            return None;
        }
        let (mine, theirs): (Vec<&str>, Vec<&str>) = (
            self.host.split('.').collect(),
            url.host.split('.').collect(),
        );
        if mine.len() != theirs.len() || mine.iter().zip(&theirs).any(|(m, t)| *m != "*" && m != t)
        {
            return None;
        }
        let path = self.path.strip_suffix('/').unwrap_or(&self.path);
        let rest = url.path.strip_prefix(path)?;
        (rest.is_empty() || rest.starts_with('/')).then_some((
            self.host.len(),
            path.len() + 1,
            self.user.is_some(),
        ))
    }
}

/// `%` codes only where they are needed, in capitals.
fn normal_escapes(text: &str) -> Result<String, &'static str> {
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let mut byte = bytes[at];
        let mut coded = false;
        at += 1;
        if byte == b'%' {
            let hex = bytes
                .get(at..at + 2)
                .and_then(|h| std::str::from_utf8(h).ok());
            let hex = hex.filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
            byte = hex
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or("invalid %XX escape sequence")?;
            coded = true;
            at += 2;
        }
        let unsafe_ = byte <= b' ' || byte >= 0x7f || b"<>\"%{}|\\^`".contains(&byte);
        if unsafe_ || coded && b":/?#[]@!$&'()*+,;=".contains(&byte) {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refspecs() {
        let all = Refspec::parse("+refs/heads/*:refs/remotes/o/*").unwrap();
        assert!(all.force);
        assert_eq!(
            all.map("refs/heads/a/b").as_deref(),
            Some("refs/remotes/o/a/b")
        );
        assert_eq!(all.map("refs/tags/x"), None);
        assert_eq!(Refspec::parse("a/*:b"), None);
        assert!(Refspec::parse("^refs/heads/x").unwrap().negative);
        assert_eq!(Refspec::parse("main").unwrap().dst, None);
        assert!(Refspec::for_push(":").unwrap().is_matching());
        assert!(Refspec::for_push("HEAD~2:refs/heads/x").is_ok());
        for bad in ["a..b", "x:a b", "^", "a*b*c", "main:"] {
            assert!(Refspec::for_push(bad).is_err(), "{bad}");
        }
        assert!(Refspec::for_fetch("refs/../../x:y").is_err());
    }

    #[test]
    fn names() {
        assert!(
            stands_for("main", "refs/heads/main") && stands_for("heads/main", "refs/heads/main")
        );
        assert!(
            stands_for("origin", "refs/remotes/origin/HEAD")
                && !stands_for("ain", "refs/heads/main")
        );
        assert_eq!(
            shown_url("https://a:b@c.example/x@y"),
            "https://c.example/x@y"
        );
        assert_eq!(shown_url("../a@b/c"), "../a@b/c");
    }
}
