//! Path arguments: `src`, `*.rs`, `:(exclude)target`, `:/docs`.

use crate::error::{Res, bail};
use crate::ignore::{has_glob, wildmatch};
use crate::repo::Repo;

#[derive(Clone, Debug)]
struct Item {
    /// As given, for messages.
    text: String,
    /// From the top of the working tree, without a slash at the end.
    pattern: String,
    /// The part before the first special character.
    fixed: String,
    exclude: bool,
    /// `*` does not match `/`.
    glob: bool,
    literal: bool,
    fold: bool,
    dir_only: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Pathspec {
    items: Vec<Item>,
}

/// Join and simplify. `None`: it leaves the working tree.
pub(crate) fn normalize(prefix: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = prefix.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

impl Repo {
    /// A path argument as a path from the top of the working tree.
    pub(crate) fn repo_path(&self, arg: &str) -> Res<String> {
        let outside = || {
            let top = self.work_tree.clone().unwrap_or_default();
            crate::error::fatal!(
                "{arg}: '{arg}' is outside repository at '{}'",
                top.display()
            )
        };
        if arg.starts_with('/') {
            let top = self.top()?;
            let full = crate::host::resolve(top, arg);
            return match full.strip_prefix(top) {
                Ok(rest) => Ok(rest.to_string_lossy().into_owned()),
                Err(_) => Err(outside()),
            };
        }
        normalize(&self.prefix, arg).ok_or_else(outside)
    }

    pub(crate) fn pathspec(&self, args: &[String]) -> Res<Pathspec> {
        let mut items = Vec::new();
        for arg in args {
            if arg.is_empty() {
                bail!(
                    "empty string is not a valid pathspec. please use . instead if you meant to match all paths"
                );
            }
            let mut item = Item {
                text: arg.clone(),
                pattern: String::new(),
                fixed: String::new(),
                exclude: false,
                glob: self.host.is_yes("GIT_GLOB_PATHSPECS"),
                literal: self.globals.literal_pathspecs
                    || self.host.is_yes("GIT_LITERAL_PATHSPECS"),
                fold: self.host.is_yes("GIT_ICASE_PATHSPECS"),
                dir_only: false,
            };
            let mut top = false;
            let mut rest = arg.as_str();
            // Unless `:(glob)` says other.
            let noglob = self.host.is_yes("GIT_NOGLOB_PATHSPECS");
            if !item.literal
                && let Some(long) = arg.strip_prefix(":(")
            {
                let Some(end) = long.find(')') else {
                    bail!("Missing ')' at the end of pathspec magic in '{arg}'");
                };
                for word in long[..end].split(',').filter(|w| !w.is_empty()) {
                    match word {
                        "top" => top = true,
                        "exclude" => item.exclude = true,
                        "glob" => item.glob = true,
                        "literal" => item.literal = true,
                        "icase" => item.fold = true,
                        w if w.starts_with("attr:") => {
                            bail!("pathspec magic 'attr' is not supported: '{arg}'")
                        }
                        w => bail!("Invalid pathspec magic '{w}' in '{arg}'"),
                    }
                }
                rest = &long[end + 1..];
            } else if !item.literal
                && let Some(short) = arg.strip_prefix(':')
            {
                rest = short;
                while let Some(c) = rest.chars().next() {
                    match c {
                        '/' => top = true,
                        '!' | '^' => item.exclude = true,
                        ':' => {
                            rest = &rest[1..];
                            break;
                        }
                        _ => break,
                    }
                    rest = &rest[1..];
                }
            }
            item.pattern = if top {
                normalize("", rest).unwrap_or_default()
            } else {
                self.repo_path(rest)?
            };
            item.dir_only = rest.ends_with('/') && !item.pattern.is_empty();
            if !has_glob(&item.pattern) || noglob && !item.glob {
                item.literal = true;
            }
            let end = if item.literal {
                item.pattern.len()
            } else {
                item.pattern
                    .find(['*', '?', '[', '\\'])
                    .unwrap_or(item.pattern.len())
            };
            item.fixed = item.pattern[..end].to_string();
            items.push(item);
        }
        // Only exclusions: from everything.
        if !items.is_empty() && items.iter().all(|i| i.exclude) {
            items.push(Item {
                text: ":/".into(),
                pattern: String::new(),
                fixed: String::new(),
                exclude: false,
                glob: false,
                literal: true,
                fold: false,
                dir_only: false,
            });
        }
        Ok(Pathspec { items })
    }
}

impl Item {
    fn matches(&self, path: &str) -> bool {
        if self.pattern.is_empty() {
            return true;
        }
        let same = |a: &str, b: &str| {
            if self.fold {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        if let Some(head) = path.get(..self.pattern.len())
            && same(head, &self.pattern)
        {
            if path.len() == self.pattern.len() {
                return !self.dir_only;
            }
            if path.as_bytes()[self.pattern.len()] == b'/' {
                return true;
            }
        }
        !self.literal && wildmatch(&self.pattern, path, self.glob, self.fold)
    }
}

impl Pathspec {
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        self.items.is_empty()
            || (self.items.iter().any(|i| !i.exclude && i.matches(path))
                && !self.items.iter().any(|i| i.exclude && i.matches(path)))
    }

    /// `matches`, and no more than `most` directories below what is named.
    /// Special characters lift that.
    pub(crate) fn matches_near(&self, path: &str, most: Option<usize>) -> bool {
        let Some(most) = most.filter(|_| self.matches(path)) else {
            return most.is_none() && self.matches(path);
        };
        let depth = |below: &str| below.trim_start_matches('/').matches('/').count();
        if self.items.is_empty() {
            return depth(path) <= most;
        }
        self.items
            .iter()
            .filter(|i| !i.exclude && i.matches(path))
            .any(|i| match path.strip_prefix(i.pattern.as_str()) {
                Some(below) => depth(below) <= most,
                None => true,
            })
    }

    /// Whether something below `dir` ("a/b/") could match.
    pub(crate) fn may_match_below(&self, dir: &str) -> bool {
        if self.items.is_empty() {
            return true;
        }
        let name = dir.trim_end_matches('/');
        self.items.iter().any(|i| {
            !i.exclude
                && (i.fold
                    || i.fixed.starts_with(dir)
                    || i.matches(dir)
                    || i.matches(name)
                    || (!i.literal && dir.starts_with(&i.fixed)))
        })
    }

    /// Items, other than exclusions, that match none of the paths.
    pub(crate) fn unmatched<'a>(&self, paths: impl Iterator<Item = &'a str>) -> Vec<&str> {
        let mut left: Vec<&Item> = self.items.iter().filter(|i| !i.exclude).collect();
        for path in paths {
            if left.is_empty() {
                break;
            }
            left.retain(|i| !i.matches(path));
        }
        left.iter().map(|i| i.text.as_str()).collect()
    }

    /// The items that name one path each, with that path.
    pub(crate) fn plain(&self) -> impl Iterator<Item = (&str, &str)> {
        self.items
            .iter()
            .filter(|i| !i.exclude)
            .map(|i| (i.text.as_str(), i.pattern.as_str()))
    }

    /// The directories that lead to what the items name.
    pub(crate) fn above(&self) -> Vec<String> {
        let mut out = Vec::new();
        for item in self.items.iter().filter(|i| !i.exclude) {
            let start = if item.literal {
                &item.pattern
            } else {
                &item.fixed
            };
            out.extend(
                start
                    .match_indices('/')
                    .map(|(n, _)| start[..n].to_string()),
            );
            if *start == item.pattern {
                out.push(start.clone());
            }
        }
        out.retain(|p| !p.is_empty());
        out.sort();
        out.dedup();
        out
    }

    /// Words of `:(…)` that change what a path matches.
    pub(crate) fn magic(&self) -> Vec<&'static str> {
        let any = |f: fn(&Item) -> bool| self.items.iter().any(f);
        let all = [
            ("glob", any(|i| i.glob)),
            ("icase", any(|i| i.fold)),
            ("exclude", any(|i| i.exclude)),
        ];
        all.iter().filter(|m| m.1).map(|m| m.0).collect()
    }

    /// `--follow` needs exactly one path.
    pub(crate) fn single(&self) -> Option<&str> {
        match &self.items[..] {
            [one] if one.literal && !one.exclude => Some(&one.pattern),
            _ => None,
        }
    }

    pub(crate) fn exact(path: &str) -> Self {
        Self {
            items: vec![Item {
                text: path.into(),
                pattern: path.into(),
                fixed: path.into(),
                exclude: false,
                glob: false,
                literal: true,
                fold: false,
                dir_only: false,
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(normalize("a/b/", "../c").as_deref(), Some("a/c"));
        assert_eq!(normalize("", ".").as_deref(), Some(""));
        assert_eq!(normalize("a/", "../.."), None);
        let one = Pathspec::exact("src");
        assert!(one.matches("src/x") && one.matches("src") && !one.matches("srcx"));
        assert!(one.may_match_below("src/") && !one.may_match_below("doc/"));
        assert!(Pathspec::exact("a/b/c").may_match_below("a/"));
    }
}
